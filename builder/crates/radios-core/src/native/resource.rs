//! Family-86 decoded resource reader/writer and clone operations.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use anyhow::{Result, anyhow, bail};
use serde_json::{Value, json};

pub const FOOTER: [u8; 16] = [4, 0, 0, 0, 0, 0, 0, 0, 4, 0, 0, 0, 0, 0, 0, 0];

/// Jenkins one-at-a-time over UTF-8 bytes (case-sensitive variant).
pub fn joaat(text: &str) -> u32 {
    let mut h: u32 = 0;
    for byte in text.as_bytes() {
        h = h.wrapping_add(*byte as u32);
        h = h.wrapping_add(h << 10);
        h ^= h >> 6;
    }
    h = h.wrapping_add(h << 3);
    h ^= h >> 11;
    h = h.wrapping_add(h << 15);
    h
}

pub fn u32_at(data: &[u8], at: usize) -> Result<u32> {
    let slice = data
        .get(at..at + 4)
        .ok_or_else(|| anyhow!("unexpected end of data at offset {at}"))?;
    Ok(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn put_u32(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn patch_u32(buf: &mut [u8], at: usize, value: u32) {
    buf[at..at + 4].copy_from_slice(&value.to_le_bytes());
}

#[derive(Debug, Clone)]
pub struct Resource {
    pub data: Vec<u8>,
    pub data_size: usize,
    pub pairs: Vec<(u32, usize)>,
    pub rows: Vec<(u32, u32)>,
    pub locations: Vec<usize>,
    pub table0: Vec<u32>,
    pub data_region: Vec<u8>,
    pub length_by_offset: BTreeMap<usize, usize>,
    pub location_set: HashSet<usize>,
}

impl Resource {
    pub fn parse(data: &[u8]) -> Result<Self> {
        let family = u32_at(data, 0)?;
        let size = u32_at(data, 4)? as usize;
        if family != 86 {
            bail!("expected family 86, got {family}");
        }
        let index_at = 8usize
            .checked_add(size)
            .ok_or_else(|| anyhow!("family-86 resource size overflow"))?;
        let footer = data
            .get(index_at..index_at + 16)
            .ok_or_else(|| anyhow!("family-86 index footer is missing"))?;
        if footer != FOOTER {
            bail!("family-86 index footer is missing");
        }
        let count = u32_at(data, index_at + 16)? as usize;
        let mut pairs = Vec::with_capacity(count);
        for i in 0..count {
            let key = u32_at(data, index_at + 20 + 8 * i)?;
            let offset = u32_at(data, index_at + 24 + 8 * i)? as usize;
            pairs.push((key, offset));
        }
        let mut at = index_at + 20 + 8 * count;
        let widths = [4usize, 4, 4, 8, 4];
        let mut tables: Vec<(usize, usize, usize)> = Vec::new();
        for width in widths {
            let n = u32_at(data, at)? as usize;
            tables.push((at + 4, n, width));
            at += 4 + n * width;
        }
        if at != data.len() {
            bail!("family-86 auxiliary tables do not exhaust the resource");
        }
        let (t0_off, t0_n, _) = tables[0];
        let (t3_off, t3_n, _) = tables[3];
        let (t4_off, t4_n, _) = tables[4];
        let mut table0 = Vec::with_capacity(t0_n);
        for i in 0..t0_n {
            table0.push(u32_at(data, t0_off + 4 * i)?);
        }
        let mut rows = Vec::with_capacity(t3_n);
        for i in 0..t3_n {
            let key = u32_at(data, t3_off + 8 * i)?;
            let flags = u32_at(data, t3_off + 8 * i + 4)?;
            rows.push((key, flags));
        }
        let mut locations = Vec::with_capacity(t4_n);
        for i in 0..t4_n {
            locations.push(u32_at(data, t4_off + 4 * i)? as usize);
        }
        let mut ordered: Vec<usize> = pairs.iter().map(|(_, offset)| *offset).collect();
        ordered.sort_unstable();
        let mut length_by_offset = BTreeMap::new();
        for (i, offset) in ordered.iter().enumerate() {
            let end = if i + 1 < ordered.len() {
                ordered[i + 1]
            } else {
                size
            };
            length_by_offset.insert(*offset, end.saturating_sub(*offset));
        }
        let data_region = data
            .get(8..8 + size)
            .ok_or_else(|| anyhow!("family-86 data region is truncated"))?
            .to_vec();
        let location_set = locations.iter().copied().collect();
        Ok(Resource {
            data: data.to_vec(),
            data_size: size,
            pairs,
            rows,
            locations,
            table0,
            data_region,
            length_by_offset,
            location_set,
        })
    }

    /// Return `(absolute offset, length)` for an index key.
    pub fn record(&self, key: u32) -> Option<(usize, usize)> {
        let (_, offset) = self.pairs.iter().find(|(k, _)| *k == key)?;
        let length = self.length_by_offset.get(offset).copied()?;
        Some((8 + offset, length))
    }

    pub fn record_at(&self, offset: usize) -> Option<(usize, usize)> {
        let length = self.length_by_offset.get(&offset).copied()?;
        Some((8 + offset, length))
    }

    pub fn rows_by_key(&self) -> HashMap<u32, usize> {
        self.rows
            .iter()
            .enumerate()
            .map(|(i, (key, _flags))| (*key, i))
            .collect()
    }

    /// Resolve a listed reference word to `(key, flags)`.
    pub fn reference(&self, absolute_offset: usize) -> Option<(u32, u32)> {
        if !self.location_set.contains(&absolute_offset) {
            return None;
        }
        let ordinal = u32_at(&self.data, absolute_offset).ok()? as usize;
        if ordinal >= self.rows.len() {
            return None;
        }
        Some(self.rows[ordinal])
    }

    pub fn kind_records(&self, kind: u8) -> Vec<(u32, usize, usize)> {
        let mut out = Vec::new();
        for (key, offset) in &self.pairs {
            let absolute = 8 + offset;
            let Some(length) = self.length_by_offset.get(offset).copied() else {
                continue;
            };
            if self.data.get(absolute).copied() == Some(kind) {
                out.push((*key, absolute, length));
            }
        }
        out
    }
}

pub fn bank_name(resource: &Resource, offset: usize, length: usize) -> String {
    let end = (offset + 76).min(resource.data.len());
    let start = offset + 12;
    let end = end.min(offset + length);
    if start >= end {
        return String::new();
    }
    let raw = &resource.data[start..end];
    let raw = match raw.iter().position(|b| *b == 0) {
        Some(pos) => &raw[..pos],
        None => raw,
    };
    String::from_utf8_lossy(raw).into_owned()
}

pub fn find_bank(resource: &Resource, name: &str) -> Result<(u32, usize, usize)> {
    let wanted = name.to_lowercase();
    for (key, offset, length) in resource.kind_records(12) {
        if length >= 108
            && u32_at(&resource.data, offset + 8)? == key
            && bank_name(resource, offset, length).to_lowercase() == wanted
        {
            return Ok((key, offset, length));
        }
    }
    bail!("bank name not found: {name}")
}

pub fn find_slot(resource: &Resource, bank_key: u32) -> Result<(u32, usize, usize, u32)> {
    for (key, offset, length) in resource.kind_records(15) {
        if length != 20 || u32_at(&resource.data, offset + 8)? != key {
            continue;
        }
        let Some(reference) = resource.reference(offset + 16) else {
            continue;
        };
        if reference.0 == bank_key {
            let provider = resource.reference(offset + 12);
            return Ok((key, offset, length, provider.map(|p| p.0).unwrap_or(0)));
        }
    }
    bail!("slot for bank 0x{bank_key:08x} not found")
}

pub fn find_wrapper(resource: &Resource, slot_key: u32) -> Result<(u32, usize, usize, u32)> {
    for (key, offset, length) in resource.kind_records(17) {
        if length < 80 || u32_at(&resource.data, offset + 72)? != 1 {
            continue;
        }
        let Some(reference) = resource.reference(offset + 76) else {
            continue;
        };
        if reference.0 == slot_key {
            let group_row = u32_at(&resource.data, offset + 8)? as usize;
            if group_row >= resource.rows.len() {
                continue;
            }
            return Ok((key, offset, length, resource.rows[group_row].0));
        }
    }
    bail!("wrapper for slot 0x{slot_key:08x} not found")
}

pub fn find_station(resource: &Resource, key: u32) -> Result<(usize, u32)> {
    let Some((offset, _length)) = resource.record(key) else {
        bail!("station key 0x{key:08x} not found");
    };
    if resource.data.get(offset).copied() != Some(16) {
        bail!("record 0x{key:08x} is not a station (kind 16)");
    }
    Ok((offset, u32_at(&resource.data, offset + 60)?))
}

pub fn station_len(resource: &Resource, offset: usize) -> Result<usize> {
    let record = resource
        .pairs
        .iter()
        .find(|(_, index_offset)| 8 + index_offset == offset)
        .ok_or_else(|| anyhow!("station record is not indexed"))?;
    resource
        .length_by_offset
        .get(&record.1)
        .copied()
        .ok_or_else(|| anyhow!("station record length is missing"))
}

pub fn find_bank_group(resource: &Resource, group_key: u32) -> Result<(u32, usize, usize)> {
    for (key, offset, length) in resource.kind_records(28) {
        if key == group_key {
            return Ok((key, offset, length));
        }
    }
    bail!("kind-1C group 0x{group_key:08x} not found")
}

/// Clone a radio track identity chain in a family-86 resource.
pub fn build_clone(
    resource: &Resource,
    station_key: u32,
    donor_bank: &str,
    name: &str,
) -> Result<(Vec<u8>, Value)> {
    let (bank_key, bank_off, bank_len) = find_bank(resource, donor_bank)?;
    let (slot_key, slot_off, slot_len, provider_key) = find_slot(resource, bank_key)?;
    let (wrapper_key, wrapper_off, wrapper_len, group_key) = find_wrapper(resource, slot_key)?;
    let (_group_key_found, group_off, group_len) = find_bank_group(resource, group_key)?;
    let (station_off, station_count) = find_station(resource, station_key)?;
    if !resource.rows_by_key().contains_key(&wrapper_key) {
        bail!("wrapper key is not in the handle/reference rows");
    }

    let existing: HashSet<u32> = resource.pairs.iter().map(|(key, _)| *key).collect();
    let unique_key = |label: &str| -> u32 {
        let base = joaat(&format!("{name}_{label}"));
        let mut key = base;
        let mut salt = 1u32;
        while existing.contains(&key) {
            key = joaat(&format!("{name}_{label}_{salt}"));
            salt += 1;
        }
        key
    };
    let new_bank_key = unique_key("BANK");
    let new_slot_key = unique_key("SLOT");
    let new_wrapper_key = unique_key("WRAPPER");
    let new_group_key = unique_key("GROUP");
    let mut dummy_key: u32 = 0xFFFF_0001;
    while existing.contains(&dummy_key) {
        dummy_key = dummy_key.wrapping_add(1);
    }

    let base_row = resource.rows.len();
    let group_row = base_row;
    let wrapper_row = base_row + 1;
    let provider_row = base_row + 2;
    let bank_row = base_row + 3;
    let slot_row = base_row + 4;

    let mut bank = resource
        .data
        .get(bank_off..bank_off + bank_len)
        .ok_or_else(|| anyhow!("bank record is truncated"))?
        .to_vec();
    patch_u32(&mut bank, 8, new_bank_key);
    bank[12..76].fill(0);
    let mut encoded = name.as_bytes().to_vec();
    if !name.is_ascii() {
        bail!("bank name is not ASCII");
    }
    encoded.push(0);
    if encoded.len() > 64 {
        bail!("bank name is too long for the 64-byte field");
    }
    bank[12..12 + encoded.len()].copy_from_slice(&encoded);

    let mut slot = resource
        .data
        .get(slot_off..slot_off + slot_len)
        .ok_or_else(|| anyhow!("slot record is truncated"))?
        .to_vec();
    patch_u32(&mut slot, 8, new_slot_key);
    patch_u32(&mut slot, 12, provider_row as u32);
    patch_u32(&mut slot, 16, bank_row as u32);

    let mut wrapper = resource
        .data
        .get(wrapper_off..wrapper_off + wrapper_len)
        .ok_or_else(|| anyhow!("wrapper record is truncated"))?
        .to_vec();
    patch_u32(&mut wrapper, 8, group_row as u32);
    patch_u32(&mut wrapper, 76, slot_row as u32);

    let mut group = resource
        .data
        .get(group_off..group_off + group_len)
        .ok_or_else(|| anyhow!("group record is truncated"))?
        .to_vec();
    patch_u32(&mut group, 8, new_group_key);

    let station_src_len = station_len(resource, station_off)?;
    let station_src = resource
        .data
        .get(station_off..station_off + station_src_len)
        .ok_or_else(|| anyhow!("station record is truncated"))?
        .to_vec();
    let station_used = 64 + station_count as usize * 12;
    let mut station = vec![0u8; station_src.len() + 12];
    if station_used <= station_src.len() && station_used + 12 <= station.len() {
        station[..station_used].copy_from_slice(&station_src[..station_used]);
        station[station_used..station_used + 4]
            .copy_from_slice(&(wrapper_row as u32).to_le_bytes());
        station[station_used + 4..station_used + 8].copy_from_slice(&0xFFFF_FFFFu32.to_le_bytes());
        station[station_used + 8..station_used + 12].copy_from_slice(&0u32.to_le_bytes());
        let tail = &station_src[station_used..];
        station[station_used + 12..station_used + 12 + tail.len()].copy_from_slice(tail);
    }
    patch_u32(&mut station, 60, station_count + 1);

    let bank_data_off = resource.data_size;
    let slot_off_new = bank_data_off + bank.len();
    let wrapper_off_new = slot_off_new + slot.len();
    let group_off_new = wrapper_off_new + wrapper.len();
    let station_off_new = group_off_new + group.len();
    let new_size = station_off_new + station.len();

    let mut new_data = resource.data_region.clone();
    new_data.extend_from_slice(&bank);
    new_data.extend_from_slice(&slot);
    new_data.extend_from_slice(&wrapper);
    new_data.extend_from_slice(&group);
    new_data.extend_from_slice(&station);
    if new_data.len() != new_size {
        bail!("cloned family-86 data size mismatch");
    }

    let old_station_data_off = station_off - 8;
    let mut pairs: Vec<(u32, usize)> = Vec::new();
    for (key, offset) in &resource.pairs {
        if *key == station_key {
            pairs.push((*key, station_off_new));
        } else {
            pairs.push((*key, *offset));
        }
    }
    pairs.push((dummy_key, old_station_data_off));
    pairs.push((new_bank_key, bank_data_off));
    pairs.push((new_slot_key, slot_off_new));
    pairs.push((new_wrapper_key, wrapper_off_new));
    pairs.push((new_group_key, group_off_new));
    let unique_offsets: BTreeSet<usize> = pairs.iter().map(|(_, offset)| *offset).collect();
    if unique_offsets.len() != pairs.len() {
        bail!("duplicate record offsets after clone");
    }

    let station_end = station_off + station_src.len();
    let mut relocated = Vec::new();
    for location in &resource.locations {
        if station_off <= *location && *location < station_end {
            let mut relative = *location - station_off;
            if relative >= station_used {
                relative += 12;
            }
            relocated.push(8 + station_off_new + relative);
        }
    }
    let mut location_set: BTreeSet<usize> = resource.locations.iter().copied().collect();
    location_set.extend(relocated);
    location_set.insert(8 + slot_off_new + 12);
    location_set.insert(8 + slot_off_new + 16);
    location_set.insert(8 + wrapper_off_new + 76);
    location_set.insert(8 + station_off_new + station_used);
    let new_locations: Vec<usize> = location_set.into_iter().collect();
    let mut new_rows = resource.rows.clone();
    new_rows.push((new_group_key, 4));
    new_rows.push((new_wrapper_key, 4));
    new_rows.push((provider_key, 2));
    new_rows.push((new_bank_key, 4));
    new_rows.push((new_slot_key, 4));

    let mut out = Vec::new();
    put_u32(&mut out, 86);
    put_u32(&mut out, new_size as u32);
    out.extend_from_slice(&new_data);
    out.extend_from_slice(&FOOTER);
    put_u32(&mut out, pairs.len() as u32);
    for (key, offset) in &pairs {
        put_u32(&mut out, *key);
        put_u32(&mut out, *offset as u32);
    }
    put_u32(&mut out, resource.table0.len() as u32);
    for value in &resource.table0 {
        put_u32(&mut out, *value);
    }
    put_u32(&mut out, 0);
    put_u32(&mut out, 0);
    put_u32(&mut out, new_rows.len() as u32);
    for (key, flags) in &new_rows {
        put_u32(&mut out, *key);
        put_u32(&mut out, *flags);
    }
    put_u32(&mut out, new_locations.len() as u32);
    for value in &new_locations {
        put_u32(&mut out, *value as u32);
    }

    let handle = 0x0020_0000 | wrapper_row as u32;
    let leaf = name.to_lowercase();
    let info = json!({
        "station": format!("0x{station_key:08x}"),
        "station_entries": station_count + 1,
        "donor_bank": donor_bank,
        "donor_slot": format!("0x{slot_key:08x}"),
        "provider_key": format!("0x{provider_key:08x}"),
        "new_bank": name,
        "new_bank_key": format!("0x{new_bank_key:08x}"),
        "new_slot_key": format!("0x{new_slot_key:08x}"),
        "new_wrapper_key": format!("0x{new_wrapper_key:08x}"),
        "new_group_key": format!("0x{new_group_key:08x}"),
        "wrapper_row": wrapper_row,
        "handle": format!("0x{handle:08x}"),
        "awc_leaf": leaf,
        "awc_channel_id": format!("0x{:08x}", joaat(&leaf) & 0x1FFF_FFFF),
        "bytes": out.len(),
    });
    Ok((out, info))
}
