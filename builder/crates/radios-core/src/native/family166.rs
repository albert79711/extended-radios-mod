//! Family-166 decoded resource reader/writer (provider and wave records).

use std::collections::{BTreeMap, HashSet};

use anyhow::{Result, anyhow, bail};
use serde_json::{Value, json};

use super::resource::{joaat, u32_at};

pub const DEFAULT_STATION: u32 = 0x8929_0E4E;
pub const DEFAULT_GROUP: u32 = 0x2BE4_2A81;
pub const DEFAULT_PROVIDER: u32 = 0xA9EF_8616;
pub const DEFAULT_WAVE: u32 = 0xB8E3_A66D;
pub const SINGLE_SLOT_WRAPPER: u32 = 0x0020_284B;

#[derive(Debug, Clone)]
pub struct Family166 {
    pub data: Vec<u8>,
    pub size: usize,
    pub data_end: usize,
    pub section_at: usize,
    pub section_end: usize,
    pub opaque_at: usize,
    pub opaque_end: usize,
    pub pairs: Vec<(u32, usize)>,
    pub by_key: BTreeMap<u32, usize>,
    pub tables: Vec<(u32, Vec<u8>)>,
    pub rows: Vec<(u32, u32)>,
    pub locations: Vec<usize>,
    location_set: HashSet<usize>,
}

impl Family166 {
    pub fn parse(data: &[u8]) -> Result<Self> {
        let family = u32_at(data, 0)?;
        let size = u32_at(data, 4)? as usize;
        if family != 166 {
            bail!("expected family 166, got {family}");
        }
        let data_end = 8 + size;
        let section_at = data_end;
        let section_size = u32_at(data, section_at)? as usize;
        let section_end = section_at + 4 + section_size;
        let opaque_at = section_end;
        let opaque_size = u32_at(data, opaque_at)? as usize;
        let opaque_end = opaque_at + 4 + opaque_size;
        let count = u32_at(data, opaque_end)? as usize;
        let mut pairs = Vec::with_capacity(count);
        let mut by_key = BTreeMap::new();
        for i in 0..count {
            let key = u32_at(data, opaque_end + 4 + 8 * i)?;
            let offset = u32_at(data, opaque_end + 8 + 8 * i)? as usize;
            pairs.push((key, offset));
            by_key.insert(key, offset);
        }
        let mut at = opaque_end + 4 + 8 * count;
        let widths = [4usize, 4, 4, 8, 4];
        let mut tables = Vec::new();
        for width in widths {
            let n = u32_at(data, at)? as usize;
            let start = at + 4;
            let end = start + n * width;
            let blob = data
                .get(start..end)
                .ok_or_else(|| anyhow!("family-166 auxiliary table is truncated"))?
                .to_vec();
            tables.push((n as u32, blob));
            at = end;
        }
        if at != data.len() {
            bail!("family-166 auxiliary tables do not exhaust the resource");
        }
        let rows_blob = &tables[3].1;
        let mut rows = Vec::new();
        for i in 0..tables[3].0 as usize {
            let key = u32_at(rows_blob, 8 * i)?;
            let flags = u32_at(rows_blob, 8 * i + 4)?;
            rows.push((key, flags));
        }
        let loc_blob = &tables[4].1;
        let mut locations = Vec::new();
        for i in 0..tables[4].0 as usize {
            locations.push(u32_at(loc_blob, 4 * i)? as usize);
        }
        let location_set = locations.iter().copied().collect();
        Ok(Family166 {
            data: data.to_vec(),
            size,
            data_end,
            section_at,
            section_end,
            opaque_at,
            opaque_end,
            pairs,
            by_key,
            tables,
            rows,
            locations,
            location_set,
        })
    }

    pub fn record(&self, key: u32) -> Result<(usize, usize)> {
        let Some(offset) = self.by_key.get(&key).copied() else {
            bail!("family-166 key 0x{key:08x} not found");
        };
        let start = 8 + offset;
        let mut later: Vec<usize> = self.pairs.iter().map(|(_, offset)| *offset).collect();
        later.sort_unstable();
        let index = later
            .iter()
            .position(|value| *value == offset)
            .ok_or_else(|| anyhow!("family-166 key offset is missing"))?;
        let end = 8 + if index + 1 < later.len() {
            later[index + 1]
        } else {
            self.size
        };
        Ok((start, end - start))
    }

    pub fn reference(&self, at: usize) -> Option<(u32, u32)> {
        if !self.location_set.contains(&at) {
            return None;
        }
        let ordinal = u32_at(&self.data, at).ok()? as usize;
        if ordinal >= self.rows.len() {
            return None;
        }
        Some(self.rows[ordinal])
    }
}

/// Clone the provider/wave layout with a new duration and channel id.
#[allow(clippy::too_many_arguments)]
pub fn build_family166(
    data: &[u8],
    name: &str,
    duration_ms: u32,
    donor_provider_key: u32,
    provider_key: u32,
    wave_key: u32,
    stream_name_id: u32,
) -> Result<(Vec<u8>, Value)> {
    let res = Family166::parse(data)?;
    let (provider_at, provider_len) = res.record(donor_provider_key)?;
    if provider_len != 25
        || data.get(provider_at..provider_at + 5) != Some(&[0x08, 0x0b, 0x00, 0x01, 0x02])
    {
        bail!("donor provider is not the measured 25-byte profile");
    }
    let provider_src = data
        .get(provider_at..provider_at + provider_len)
        .ok_or_else(|| anyhow!("donor provider is truncated"))?;
    let mut provider = provider_src.to_vec();
    let Some(wave_ref) = res.reference(provider_at + 21) else {
        bail!("donor provider has no wave reference");
    };
    let (wave_at, wave_len) = res.record(wave_ref.0)?;
    if wave_len != 21 || data.get(wave_at..wave_at + 2) != Some(&[0x0c, 0x00]) {
        bail!("donor wave is not the measured 21-byte profile");
    }
    let wave_src = data
        .get(wave_at..wave_at + wave_len)
        .ok_or_else(|| anyhow!("donor wave is truncated"))?;
    let mut wave = wave_src.to_vec();

    let base = res.size;
    let provider_off = base;
    let wave_off = base + provider_len;
    let wave_row = res.rows.len();
    provider[15..19].copy_from_slice(&duration_ms.to_le_bytes());
    provider[21..25].copy_from_slice(&(wave_row as u32).to_le_bytes());
    wave[2..6].copy_from_slice(&stream_name_id.to_le_bytes());
    wave[6..10].copy_from_slice(&joaat(name).to_le_bytes());

    let region_data = data
        .get(8..res.data_end)
        .ok_or_else(|| anyhow!("family-166 data region is truncated"))?;
    let mut region = region_data.to_vec();
    region.extend_from_slice(&provider);
    region.extend_from_slice(&wave);
    let new_size = res.size + provider.len() + wave.len();

    let mut pairs = res.pairs.clone();
    pairs.push((provider_key, provider_off));
    pairs.push((wave_key, wave_off));
    pairs.sort_by_key(|item| (item.0 & 0xFF, item.0));
    let mut rows = res.rows.clone();
    rows.push((wave_key, 2));
    let mut locations = res.locations.clone();
    locations.push(8 + provider_off + 21);
    locations.push(8 + wave_off + 13);
    locations.push(8 + wave_off + 17);
    locations.sort_unstable();

    let mut out = Vec::new();
    out.extend_from_slice(&166u32.to_le_bytes());
    out.extend_from_slice(&(new_size as u32).to_le_bytes());
    out.extend_from_slice(&region);
    let section = data
        .get(res.section_at..res.opaque_end)
        .ok_or_else(|| anyhow!("family-166 section is truncated"))?;
    out.extend_from_slice(section);
    out.extend_from_slice(&(pairs.len() as u32).to_le_bytes());
    for (key, offset) in &pairs {
        out.extend_from_slice(&key.to_le_bytes());
        out.extend_from_slice(&(*offset as u32).to_le_bytes());
    }
    for (count, blob) in &res.tables[..3] {
        out.extend_from_slice(&count.to_le_bytes());
        out.extend_from_slice(blob);
    }
    out.extend_from_slice(&(rows.len() as u32).to_le_bytes());
    for (key, flags) in &rows {
        out.extend_from_slice(&key.to_le_bytes());
        out.extend_from_slice(&flags.to_le_bytes());
    }
    out.extend_from_slice(&(locations.len() as u32).to_le_bytes());
    for value in &locations {
        out.extend_from_slice(&(*value as u32).to_le_bytes());
    }

    let info = json!({
        "provider_key": format!("0x{provider_key:08x}"),
        "provider_offset": provider_off,
        "wave_key": format!("0x{wave_key:08x}"),
        "wave_offset": wave_off,
        "wave_row": wave_row,
        "duration_ms": duration_ms,
        "stream_name_id": format!("0x{stream_name_id:08x}"),
        "channel_hash": format!("0x{:08x}", joaat(name)),
        "stream_id29": format!("0x{:08x}", joaat(name) & 0x1FFF_FFFF),
    });
    Ok((out, info))
}
