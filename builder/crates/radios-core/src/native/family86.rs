//! Family-86 custom song builder (bank -> slot -> wrapper -> station entry).

use std::collections::{BTreeSet, HashSet};

use anyhow::{Result, anyhow, bail};
use serde_json::{Value, json};

use super::family166::SINGLE_SLOT_WRAPPER;
use super::resource::{
    FOOTER, Resource, find_bank, find_slot, find_station, joaat, station_len, u32_at,
};

#[allow(clippy::too_many_arguments)]
pub fn build_family86(
    data: &[u8],
    station_key: u32,
    name: &str,
    provider_key: u32,
    group_key: u32,
    bank_key: u32,
    slot_key: u32,
    wrapper_key: u32,
    bank_name: Option<&str>,
    tag_names: Option<&[String]>,
) -> Result<(Vec<u8>, Value)> {
    build_family86_multi(
        data,
        &[station_key],
        name,
        provider_key,
        group_key,
        bank_key,
        slot_key,
        wrapper_key,
        bank_name,
        tag_names,
    )
}

/// Build one custom bank/slot/wrapper and add the same wrapper to every
/// station pool in `station_keys`. This is the shared-song path: one bank,
/// slot, provider, and AWC can serve several stations.
#[allow(clippy::too_many_arguments)]
pub fn build_family86_multi(
    data: &[u8],
    station_keys: &[u32],
    name: &str,
    provider_key: u32,
    group_key: u32,
    bank_key: u32,
    slot_key: u32,
    wrapper_key: u32,
    bank_name: Option<&str>,
    tag_names: Option<&[String]>,
) -> Result<(Vec<u8>, Value)> {
    if station_keys.is_empty() {
        bail!("{name}: at least one station is required");
    }
    let mut unique_stations: Vec<u32> = Vec::new();
    for key in station_keys {
        if !unique_stations.contains(key) {
            unique_stations.push(*key);
        }
    }
    let res = Resource::parse(data)?;
    let (donor_bank_key, bank_at, bank_len) = find_bank(&res, "cooties")?;
    let (_donor_slot_key, slot_at, slot_len, _donor_provider) = find_slot(&res, donor_bank_key)?;
    let row = (SINGLE_SLOT_WRAPPER & 0x7FFFF) as usize;
    let Some(&(template_key, _)) = res.rows.get(row) else {
        bail!("single-slot wrapper row is out of range");
    };
    let (template_at, _template_len) = res
        .record(template_key)
        .ok_or_else(|| anyhow!("single-slot wrapper template record is missing"))?;
    let group_row = res
        .rows_by_key()
        .get(&group_key)
        .copied()
        .ok_or_else(|| anyhow!("group 0x{group_key:08x} has no reference row"))?;

    let base_row = res.rows.len();
    let wrapper_row = base_row;
    let bank_row = base_row + 1;
    let slot_row = base_row + 2;
    let provider_row = base_row + 3;

    let mut bank = data
        .get(bank_at..bank_at + bank_len)
        .ok_or_else(|| anyhow!("donor bank is truncated"))?
        .to_vec();
    bank[8..12].copy_from_slice(&bank_key.to_le_bytes());
    bank[12..76].fill(0);
    let raw_display = bank_name.filter(|v| !v.is_empty()).unwrap_or(name);
    let trimmed = raw_display.trim();
    let display_name = if trimmed.is_empty() { name } else { trimmed };
    let mut encoded: Vec<u8> = display_name
        .chars()
        .map(|ch| if ch.is_ascii() { ch as u8 } else { b'?' })
        .take(63)
        .collect();
    encoded.push(0);
    bank[12..12 + encoded.len()].copy_from_slice(&encoded);

    let donor_tag_count = u32_at(&bank, 0x60)? as usize;
    let mut donor_tags: Vec<(u32, usize, usize)> = Vec::new();
    for i in 0..donor_tag_count {
        let Some(reference) = res.reference(bank_at + 0x64 + i * 8) else {
            bail!("{name}: donor bank tag {i} is not a listed reference");
        };
        let (tag_key, _flags) = reference;
        let Some((tag_at, tag_len)) = res.record(tag_key) else {
            bail!("{name}: donor kind-7 record 0x{tag_key:08x} is not indexed");
        };
        if tag_len < 76 {
            bail!("{name}: donor kind-7 record 0x{tag_key:08x} is too short");
        }
        donor_tags.push((tag_key, tag_at, tag_len));
    }

    let mut slot = data
        .get(slot_at..slot_at + slot_len)
        .ok_or_else(|| anyhow!("donor slot is truncated"))?
        .to_vec();
    slot[8..12].copy_from_slice(&slot_key.to_le_bytes());
    slot[12..16].copy_from_slice(&(provider_row as u32).to_le_bytes());
    slot[16..20].copy_from_slice(&(bank_row as u32).to_le_bytes());

    let wrapper_src = data
        .get(template_at..template_at + 80)
        .ok_or_else(|| anyhow!("wrapper template is truncated"))?;
    let mut wrapper = wrapper_src.to_vec();
    wrapper[8..12].copy_from_slice(&(group_row as u32).to_le_bytes());
    wrapper[1] = 0;
    wrapper[72..76].copy_from_slice(&1u32.to_le_bytes());
    wrapper[76..80].copy_from_slice(&(slot_row as u32).to_le_bytes());

    let existing_keys: HashSet<u32> = res.pairs.iter().map(|(key, _)| *key).collect();
    let mut existing_keys = existing_keys;
    let mut tag_rows: Vec<usize> = Vec::new();
    let mut tag_keys: Vec<u32> = Vec::new();
    let mut tag_links: Vec<u32> = Vec::new();
    let mut tag_records: Vec<Vec<u8>> = Vec::new();
    let tag_names_arg = tag_names.filter(|names| !names.is_empty());
    let tag_count = tag_names_arg
        .map(|names| names.len())
        .unwrap_or(donor_tags.len());
    if tag_count > 0 && donor_tags.is_empty() {
        bail!("{name}: donor bank has no artist tags");
    }
    for i in 0..tag_count {
        let (_tag_key, tag_at, tag_len) = donor_tags[i % donor_tags.len()];
        let mut new_tag_key = joaat(&format!("{name}_k7_{i}"));
        let mut salt = 1u32;
        while existing_keys.contains(&new_tag_key) {
            new_tag_key = joaat(&format!("{name}_k7_{i}_{salt}"));
            salt += 1;
        }
        existing_keys.insert(new_tag_key);

        let mut tag = data
            .get(tag_at..tag_at + tag_len)
            .ok_or_else(|| anyhow!("donor kind-7 record is truncated"))?
            .to_vec();
        let raw = if let Some(names) = tag_names_arg {
            names
                .get(i)
                .ok_or_else(|| anyhow!("{name}: missing tag name {i}"))?
                .clone()
        } else if tag_count == 1 {
            format!("{name}_TRACK")
        } else {
            format!("{name}_TRACK{i}")
        };
        let mut label: Vec<u8> = raw
            .to_uppercase()
            .chars()
            .map(|ch| if ch.is_ascii() { ch as u8 } else { b'?' })
            .take(60)
            .collect();
        label.push(0);
        tag[5..5 + label.len()].copy_from_slice(&label);
        let zero_from = 5 + label.len();
        if zero_from <= 0x48 {
            tag[zero_from..0x48].fill(0);
        }
        let link = u32_at(&tag, 0x48)?;
        tag_links.push(link);
        tag_records.push(tag);
        tag_rows.push(base_row + 4 + i);
        tag_keys.push(new_tag_key);
    }

    bank[0x60..0x64].copy_from_slice(&(tag_rows.len() as u32).to_le_bytes());
    let mut tag_table = vec![0u8; tag_rows.len() * 8];
    for (i, tag_row) in tag_rows.iter().enumerate() {
        tag_table[i * 8..i * 8 + 4].copy_from_slice(&(*tag_row as u32).to_le_bytes());
        tag_table[i * 8 + 4..i * 8 + 8].copy_from_slice(&0u32.to_le_bytes());
    }
    let mut new_bank = bank[..100.min(bank.len())].to_vec();
    new_bank.extend_from_slice(&tag_table);
    let bank = new_bank;

    struct MovedStation {
        key: u32,
        old_at: usize,
        old_len: usize,
        used: usize,
        entries: u32,
        offset: usize,
        bytes: Vec<u8>,
    }
    let pad = (4 - (res.data_size % 4)) % 4;
    let bank_off = res.data_size + pad;
    let slot_off = bank_off + bank.len();
    let wrapper_off = slot_off + slot.len();
    let mut cursor = wrapper_off + wrapper.len();
    let mut moved_stations: Vec<MovedStation> = Vec::new();
    for &station_key in &unique_stations {
        let (station_at, station_count) = find_station(&res, station_key)?;
        let station_src_len = station_len(&res, station_at)?;
        let station_src = data
            .get(station_at..station_at + station_src_len)
            .ok_or_else(|| anyhow!("station record is truncated"))?
            .to_vec();
        let station_used = 64 + station_count as usize * 12;
        let mut station = vec![0u8; station_src.len() + 12];
        if station_used <= station_src.len() && station_used + 12 <= station.len() {
            station[..station_used].copy_from_slice(&station_src[..station_used]);
            station[station_used..station_used + 4]
                .copy_from_slice(&(wrapper_row as u32).to_le_bytes());
            station[station_used + 4..station_used + 8]
                .copy_from_slice(&0xFFFF_FFFFu32.to_le_bytes());
            station[station_used + 8..station_used + 12].copy_from_slice(&0u32.to_le_bytes());
            let tail = &station_src[station_used..];
            station[station_used + 12..station_used + 12 + tail.len()].copy_from_slice(tail);
        }
        station[60..64].copy_from_slice(&(station_count + 1).to_le_bytes());
        let station_off = cursor;
        cursor += station.len();
        moved_stations.push(MovedStation {
            key: station_key,
            old_at: station_at,
            old_len: station_src_len,
            used: station_used,
            entries: station_count + 1,
            offset: station_off,
            bytes: station,
        });
    }
    let station_base = wrapper_off + wrapper.len();
    let _ = station_base;
    let mut tag_offsets = Vec::new();
    let mut tag_bytes = Vec::new();
    for tag in &tag_records {
        tag_offsets.push(cursor + tag_bytes.len());
        tag_bytes.extend_from_slice(tag);
    }
    let mut region = res.data_region.clone();
    region.resize(region.len() + pad, 0);
    region.extend_from_slice(&bank);
    region.extend_from_slice(&slot);
    region.extend_from_slice(&wrapper);
    for moved in &moved_stations {
        region.extend_from_slice(&moved.bytes);
    }
    region.extend_from_slice(&tag_bytes);

    let mut dummy_key: u32 = 0xFFFF_0001;
    let existing: HashSet<u32> = res.pairs.iter().map(|(key, _)| *key).collect();
    let mut pairs: Vec<(u32, usize)> = res
        .pairs
        .iter()
        .map(|(key, offset)| {
            if let Some(moved) = moved_stations.iter().find(|item| item.key == *key) {
                (*key, moved.offset)
            } else {
                (*key, *offset)
            }
        })
        .collect();
    for moved in &moved_stations {
        while existing.contains(&dummy_key)
            || pairs.iter().any(|(key, _)| *key == dummy_key)
        {
            dummy_key = dummy_key.wrapping_add(1);
        }
        pairs.push((dummy_key, moved.old_at - 8));
    }
    pairs.push((bank_key, bank_off));
    pairs.push((slot_key, slot_off));
    pairs.push((wrapper_key, wrapper_off));
    for (tag_key, tag_off) in tag_keys.iter().zip(tag_offsets.iter()) {
        pairs.push((*tag_key, *tag_off));
    }
    pairs.sort_by_key(|item| (item.0 & 0xFF, item.0));

    let mut location_set: BTreeSet<usize> = res.locations.iter().copied().collect();
    for moved in &moved_stations {
        let station_end = moved.old_at + moved.old_len;
        for location in &res.locations {
            if moved.old_at <= *location && *location < station_end {
                let mut relative = *location - moved.old_at;
                if relative >= moved.used {
                    relative += 12;
                }
                location_set.insert(8 + moved.offset + relative);
            }
        }
        location_set.insert(8 + moved.offset + moved.used);
    }
    location_set.insert(8 + slot_off + 12);
    location_set.insert(8 + slot_off + 16);
    location_set.insert(8 + wrapper_off + 8);
    location_set.insert(8 + wrapper_off + 76);
    for i in 0..tag_rows.len() {
        location_set.insert(8 + bank_off + 0x64 + i * 8);
    }
    for tag_off in &tag_offsets {
        location_set.insert(8 + *tag_off + 0x48);
    }
    let locations: Vec<usize> = location_set.into_iter().collect();
    let mut rows = res.rows.clone();
    rows.push((wrapper_key, 4));
    rows.push((bank_key, 4));
    rows.push((slot_key, 4));
    rows.push((provider_key, 2));
    for tag_key in &tag_keys {
        rows.push((*tag_key, 4));
    }

    let mut out = Vec::new();
    out.extend_from_slice(&86u32.to_le_bytes());
    out.extend_from_slice(&(region.len() as u32).to_le_bytes());
    out.extend_from_slice(&region);
    out.extend_from_slice(&FOOTER);
    out.extend_from_slice(&(pairs.len() as u32).to_le_bytes());
    for (key, offset) in &pairs {
        out.extend_from_slice(&key.to_le_bytes());
        out.extend_from_slice(&(*offset as u32).to_le_bytes());
    }
    out.extend_from_slice(&(res.table0.len() as u32).to_le_bytes());
    for value in &res.table0 {
        out.extend_from_slice(&value.to_le_bytes());
    }
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&(rows.len() as u32).to_le_bytes());
    for (key, flags) in &rows {
        out.extend_from_slice(&key.to_le_bytes());
        out.extend_from_slice(&flags.to_le_bytes());
    }
    out.extend_from_slice(&(locations.len() as u32).to_le_bytes());
    for value in &locations {
        out.extend_from_slice(&(*value as u32).to_le_bytes());
    }

    let handle = 0x0020_0000 | wrapper_row as u32;
    let info_tag_names: Vec<String> = (0..tag_rows.len())
        .map(|i| {
            if let Some(names) = tag_names_arg {
                names[i].to_uppercase()
            } else {
                name.to_uppercase()
            }
        })
        .collect();
    let first = &moved_stations[0];
    let station_infos: Vec<Value> = moved_stations
        .iter()
        .map(|moved| {
            json!({
                "station": format!("0x{:08x}", moved.key),
                "station_offset": moved.offset,
                "station_entries": moved.entries,
            })
        })
        .collect();
    let info = json!({
        "handle": format!("0x{handle:08x}"),
        "wrapper_row": wrapper_row,
        "wrapper_offset": wrapper_off,
        "bank_offset": bank_off,
        "slot_offset": slot_off,
        "station_offset": first.offset,
        "station_entries": first.entries,
        "stations": station_infos,
        "group_key": format!("0x{group_key:08x}"),
        "group_row": group_row,
        "bank_key": format!("0x{bank_key:08x}"),
        "slot_key": format!("0x{slot_key:08x}"),
        "wrapper_key": format!("0x{wrapper_key:08x}"),
        "kind7_rows": tag_rows,
        "kind7_offsets": tag_offsets,
        "kind7_links": tag_links,
        "kind7_keys": tag_keys.iter().map(|key| format!("0x{key:08x}")).collect::<Vec<_>>(),
        "bank_name": display_name,
        "tag_names": info_tag_names,
    });
    Ok((out, info))
}
