//! ADAT/AWC container reader/writer and ffmpeg-based Opus encoding.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

use anyhow::{Result, anyhow, bail};
use serde::{Deserialize, Serialize};

use crate::json::py_round;

pub const BLOCK: usize = 0x800;
pub const CHUNK: usize = 0x80000;
pub const MAX_SUB: usize = 254;
pub const RATE: u32 = 48_000;
pub const FRAME: usize = 960;
pub const CODEC_OPUS: u8 = 0x0B;
pub const FLAGS: u32 = 0xFF25_0001;
pub const TAG_DESCRIPTOR: u8 = 0x48;
pub const TAG_DATA: u8 = 0x55;
pub const TAG_BLOCKS: u8 = 0xA3;
pub const TAG_MARKERS: u8 = 0xBD;

/// Jenkins one-at-a-time over lowercase ASCII (case-insensitive variant).
pub fn joaat(text: &str) -> u32 {
    let mut h: u32 = 0;
    for byte in text.to_lowercase().bytes() {
        h = h.wrapping_add(byte as u32);
        h = h.wrapping_add(h << 10);
        h ^= h >> 6;
    }
    h = h.wrapping_add(h << 3);
    h ^= h >> 11;
    h = h.wrapping_add(h << 15);
    h
}

pub const TAG_TRACKID: u32 = 0xA6D9_3246;
pub const TAG_INTRO: u32 = 0xDA8F_5F53;
pub const TAG_OUTRO: u32 = 0x5D40_B28D;
pub const TAG_DJ: u32 = 0x08DB_A0F8;
pub const TAG_BEAT: u32 = 0xE89A_E78C;
pub const TAG_LOW: u32 = 0x0C80_1D6C;
pub const TAG_MEDIUM: u32 = 0x74E0_6FAC;
pub const TAG_HIGH: u32 = 0x3A42_3FE8;

pub fn energy_tag(level: &str) -> Option<u32> {
    match level.to_uppercase().as_str() {
        "LOW" => Some(TAG_LOW),
        "MEDIUM" => Some(TAG_MEDIUM),
        "HIGH" => Some(TAG_HIGH),
        _ => None,
    }
}

pub fn marker_names() -> BTreeMap<u32, &'static str> {
    BTreeMap::from([
        (TAG_TRACKID, "TRACKID"),
        (TAG_INTRO, "INTRO"),
        (TAG_OUTRO, "OUTRO"),
        (TAG_DJ, "DJ"),
        (TAG_BEAT, "BEAT"),
        (TAG_LOW, "LOW"),
        (TAG_MEDIUM, "MEDIUM"),
        (TAG_HIGH, "HIGH"),
    ])
}

/// Build a `0xbd` marker chunk. Positions are 48 kHz frames.
pub fn markers_blob(events: &[(u32, f32, u32)]) -> Vec<u8> {
    let mut out = Vec::with_capacity(events.len() * 16);
    for (tag, value, position) in events {
        out.extend_from_slice(&tag.to_le_bytes());
        out.extend_from_slice(&value.to_bits().to_le_bytes());
        out.extend_from_slice(&position.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
    }
    out
}

#[derive(Debug, Clone)]
pub struct SongMarkerOptions<'a> {
    pub track_id: Option<i64>,
    pub intro_frames: u32,
    pub outro_frames: Option<u32>,
    pub energy: &'a [(String, u32)],
    pub beats: &'a [u32],
    pub beat_sections: &'a [(u32, u32)],
    pub dj: &'a [u32],
}

impl Default for SongMarkerOptions<'_> {
    fn default() -> Self {
        SongMarkerOptions {
            track_id: None,
            intro_frames: 24_000,
            outro_frames: None,
            energy: &[],
            beats: &[],
            beat_sections: &[],
            dj: &[],
        }
    }
}

pub fn song_markers(frames: u32, options: &SongMarkerOptions<'_>) -> Result<Vec<u8>> {
    let mut events: Vec<(u32, f32, u32)> = Vec::new();
    if let Some(track_id) = options.track_id {
        events.push((TAG_TRACKID, track_id as f32, 0));
    }
    events.push((TAG_INTRO, 0.0, options.intro_frames.min(frames)));
    for (level, position) in options.energy {
        let Some(tag) = energy_tag(level) else {
            bail!("unknown energy level '{}'", level);
        };
        events.push((tag, 0.0, (*position).min(frames)));
    }
    for (position, count) in options.beat_sections {
        events.push((TAG_BEAT, (*count).max(1) as f32, (*position).min(frames)));
    }
    for position in options.beats {
        events.push((TAG_BEAT, 0.0, (*position).min(frames)));
    }
    for position in options.dj {
        events.push((TAG_DJ, 0.0, (*position).min(frames)));
    }
    events.push((
        TAG_OUTRO,
        0.0,
        options.outro_frames.unwrap_or(frames).min(frames),
    ));
    events.sort_by_key(|event| event.2);
    Ok(markers_blob(&events))
}

/// Opus TOC duration in 48 kHz frames.
pub fn packet_frames(packet: &[u8]) -> u32 {
    if packet.is_empty() {
        return 0;
    }
    let toc = packet[0];
    let config = toc >> 3;
    let frame = if config < 12 {
        [480u32, 960, 1920, 2880][(config & 3) as usize]
    } else if config < 16 {
        [480u32, 960][(config & 1) as usize]
    } else {
        [120u32, 240, 480, 960][(config & 3) as usize]
    };
    let mode = toc & 3;
    let count = if mode == 0 {
        1
    } else if mode == 1 || mode == 2 {
        2
    } else if packet.len() > 1 {
        (packet[1] & 0x3F) as u32
    } else {
        0
    };
    frame * count
}

pub fn max_subblocks(chunk_bytes: usize) -> Result<usize> {
    let mut count = chunk_bytes / BLOCK;
    while count > 0 {
        let header = ((24 + 4 * count + BLOCK - 1) / BLOCK) * BLOCK;
        if header + count * BLOCK <= chunk_bytes {
            return Ok(count);
        }
        count -= 1;
    }
    bail!("chunk_bytes {chunk_bytes:#x} cannot hold one subblock")
}

pub fn pack_subblocks(packets: &[Vec<u8>]) -> Result<Vec<Vec<u8>>> {
    let mut subs = Vec::new();
    let mut current: Vec<u8> = Vec::new();
    for packet in packets {
        if packet.is_empty() || packet.len() > BLOCK - 2 {
            bail!(
                "Opus packet length {} does not fit a subblock",
                packet.len()
            );
        }
        if current.len() + 2 + packet.len() > BLOCK {
            current.resize(BLOCK, 0);
            subs.push(std::mem::take(&mut current));
        }
        current.extend_from_slice(&(packet.len() as u16).to_le_bytes());
        current.extend_from_slice(packet);
    }
    if !current.is_empty() {
        current.resize(BLOCK, 0);
        subs.push(current);
    }
    Ok(subs)
}

#[derive(Debug, Clone)]
pub struct MusicAwcOptions {
    pub samples: Option<u32>,
    pub markers: Vec<u8>,
    pub extra: Vec<u32>,
    pub descriptor_unknown: u16,
    pub chunk_bytes: u32,
}

impl Default for MusicAwcOptions {
    fn default() -> Self {
        MusicAwcOptions {
            samples: None,
            markers: Vec::new(),
            extra: vec![0, 0, 0],
            descriptor_unknown: 0x11,
            chunk_bytes: CHUNK as u32,
        }
    }
}

/// Build one ADAT music container from packetized 48 kHz Opus.
pub fn build_music_awc(
    name: &str,
    packets: &[Vec<u8>],
    channels: u32,
    options: &MusicAwcOptions,
) -> Result<Vec<u8>> {
    if channels != 1 && channels != 2 {
        bail!("music channel count must be 1 or 2");
    }
    let chunk_bytes = options.chunk_bytes as usize;
    if chunk_bytes % BLOCK != 0 {
        bail!("chunk_bytes must be a whole number of 2 KiB subblocks");
    }
    let max_sub = if chunk_bytes == CHUNK {
        MAX_SUB
    } else {
        max_subblocks(chunk_bytes)?
    };
    let subs = pack_subblocks(packets)?;
    if subs.is_empty() {
        bail!("at least one Opus packet is required");
    }
    let groups: Vec<&[Vec<u8>]> = subs.chunks(max_sub).collect();
    let channel_id = joaat(name) & 0x1FFF_FFFF;
    let total_frames: u32 = packets.iter().map(|p| packet_frames(p)).sum();
    let samples = options
        .samples
        .unwrap_or_else(|| total_frames.wrapping_mul(channels));

    let mut blocks: Vec<Vec<u8>> = Vec::new();
    let mut starts: Vec<u32> = Vec::new();
    let mut counter: u32 = 0;
    for (index, group) in groups.iter().enumerate() {
        starts.push(counter);
        let mut table: Vec<u32> = Vec::new();
        let mut block_samples: u32 = 0;
        for sub in group.iter() {
            table.push(counter);
            let mut frames: u32 = 0;
            let mut at = 0usize;
            while at + 2 <= BLOCK {
                let size = u16::from_le_bytes([sub[at], sub[at + 1]]) as usize;
                if size == 0 {
                    break;
                }
                let end = (at + 2 + size).min(sub.len());
                frames += packet_frames(&sub[at + 2..end]);
                at += 2 + size;
            }
            counter = counter.wrapping_add(frames * channels);
            block_samples = block_samples.wrapping_add(frames * channels);
        }
        let header_len = ((24 + 4 * group.len() + BLOCK - 1) / BLOCK) * BLOCK;
        let mut body = Vec::new();
        body.extend_from_slice(&0xFFFF_FFFFu32.to_le_bytes());
        body.extend_from_slice(&(group.len() as u32).to_le_bytes());
        body.extend_from_slice(&0u32.to_le_bytes());
        body.extend_from_slice(&block_samples.to_le_bytes());
        body.extend_from_slice(&0u32.to_le_bytes());
        body.extend_from_slice(&0u32.to_le_bytes());
        for value in &table {
            body.extend_from_slice(&value.to_le_bytes());
        }
        if body.len() < header_len {
            body.resize(header_len, 0);
        }
        for sub in group.iter() {
            body.extend_from_slice(sub);
        }
        if index + 1 < groups.len() && body.len() < chunk_bytes {
            body.resize(chunk_bytes, 0);
        }
        blocks.push(body);
    }
    let mut data = Vec::new();
    for block in &blocks {
        data.extend_from_slice(block);
    }

    let mut descriptor = Vec::new();
    descriptor.extend_from_slice(&(blocks.len() as u32).to_le_bytes());
    descriptor.extend_from_slice(&options.chunk_bytes.to_le_bytes());
    descriptor.extend_from_slice(&1u32.to_le_bytes());
    descriptor.extend_from_slice(&channel_id.to_le_bytes());
    descriptor.extend_from_slice(&samples.to_le_bytes());
    descriptor.extend_from_slice(&options.descriptor_unknown.to_le_bytes());
    descriptor.extend_from_slice(&(RATE as u16).to_le_bytes());
    descriptor.push(CODEC_OPUS);
    descriptor.push(channels as u8);
    descriptor.extend_from_slice(&0xFFFFu16.to_le_bytes());

    let mut block_table = Vec::new();
    for start in &starts {
        block_table.extend_from_slice(&start.to_le_bytes());
    }

    let mut streams: Vec<(u32, Vec<(u8, Vec<u8>)>)> = Vec::new();
    streams.push((
        0,
        vec![
            (TAG_DESCRIPTOR, descriptor),
            (TAG_DATA, data),
            (TAG_BLOCKS, block_table),
        ],
    ));
    if !options.markers.is_empty() {
        streams.push((channel_id, vec![(TAG_MARKERS, options.markers.clone())]));
    }

    let mut header_size = 16 + 2 * streams.len() + 4 * (streams.len() + 1) + 4 * streams.len();
    header_size += streams
        .iter()
        .map(|(_, tags)| 8 * tags.len())
        .sum::<usize>();

    let mut entries: Vec<(u32, u8, Vec<u8>)> = Vec::new();
    for (sid, tags) in &streams {
        for (kind, payload) in tags {
            entries.push((*sid, *kind, payload.clone()));
        }
    }
    let mut ordered: Vec<usize> = (0..entries.len()).collect();
    ordered.sort_by_key(|&index| {
        let priority = match entries[index].1 {
            TAG_BLOCKS => 0,
            TAG_DESCRIPTOR => 1,
            TAG_MARKERS => 2,
            TAG_DATA => 9,
            _ => 3,
        };
        (priority, index)
    });

    let mut offsets: BTreeMap<(u32, u8), (usize, usize)> = BTreeMap::new();
    let mut payloads: Vec<&[u8]> = Vec::new();
    let mut at = header_size;
    for index in ordered {
        let (sid, kind, payload) = &entries[index];
        at = (at + 3) & !3;
        offsets.insert((*sid, *kind), (at, payload.len()));
        payloads.push(payload);
        at += payload.len();
    }

    let mut placed: Vec<Vec<(u8, u32, u32)>> = Vec::new();
    for (sid, tags) in &streams {
        let mut row = Vec::new();
        for (kind, _payload) in tags {
            let (rel, size) = offsets[&(*sid, *kind)];
            row.push((*kind, size as u32, rel as u32));
        }
        placed.push(row);
    }

    if options.extra.len() != streams.len() + 1 {
        bail!("extra table needs streams + 1 words");
    }

    let mut out = Vec::new();
    out.extend_from_slice(b"ADAT");
    out.extend_from_slice(&FLAGS.to_le_bytes());
    out.extend_from_slice(&(streams.len() as u32).to_le_bytes());
    out.extend_from_slice(&(header_size as u32).to_le_bytes());
    let mut cumulative: u16 = 0;
    for (_, tags) in &streams {
        out.extend_from_slice(&cumulative.to_le_bytes());
        cumulative = cumulative.wrapping_add(tags.len() as u16);
    }
    for value in &options.extra {
        out.extend_from_slice(&value.to_le_bytes());
    }
    for (sid, tags) in &streams {
        let info = ((tags.len() as u32) << 29) | *sid;
        out.extend_from_slice(&info.to_le_bytes());
    }
    for row in &placed {
        for (kind, size, rel) in row {
            let word = ((*kind as u64) << 56)
                | (((*size as u64) & 0x0FFF_FFFF) << 28)
                | ((*rel as u64) & 0x0FFF_FFFF);
            out.extend_from_slice(&word.to_le_bytes());
        }
    }
    for payload in payloads {
        out.extend_from_slice(payload);
    }
    Ok(out)
}

fn read_u32(data: &[u8], at: usize) -> Result<u32> {
    let slice = data
        .get(at..at + 4)
        .ok_or_else(|| anyhow!("unexpected end of data at offset {at}"))?;
    Ok(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn read_u16(data: &[u8], at: usize) -> Result<u16> {
    let slice = data
        .get(at..at + 2)
        .ok_or_else(|| anyhow!("unexpected end of data at offset {at}"))?;
    Ok(u16::from_le_bytes([slice[0], slice[1]]))
}

fn read_u64(data: &[u8], at: usize) -> Result<u64> {
    let slice = data
        .get(at..at + 8)
        .ok_or_else(|| anyhow!("unexpected end of data at offset {at}"))?;
    Ok(u64::from_le_bytes([
        slice[0], slice[1], slice[2], slice[3], slice[4], slice[5], slice[6], slice[7],
    ]))
}

#[derive(Debug, Clone, PartialEq)]
pub struct StockAwc {
    pub channels: u8,
    pub packets: Vec<Vec<u8>>,
    pub markers: Vec<u8>,
    pub extra: Vec<u32>,
}

/// Read an AWC container for the round-trip self-check.
pub fn read_stock_awc_at(data: &[u8], offset: usize) -> Result<StockAwc> {
    let head = data
        .get(offset..offset + 16)
        .ok_or_else(|| anyhow!("not an ADAT container at that offset"))?;
    if &head[..4] != b"ADAT" {
        bail!("not an ADAT container at that offset");
    }
    let header_size = read_u32(head, 12)? as usize;
    let header = data
        .get(offset..offset + header_size)
        .ok_or_else(|| anyhow!("truncated ADAT header"))?;
    let flags = read_u32(header, 4)?;
    let streams = read_u32(header, 8)? as usize;
    let mut pos = 16 + if flags & 0x40_0000 != 0 { 4 } else { 0 };
    if flags & 0x1_0000 != 0 {
        pos += 2 * streams;
    }
    if flags & 0x20_0000 != 0 {
        pos += 4 * (streams + 1);
    }
    let info_at = pos;
    pos += 4 * streams;
    let mut tag_count = 0usize;
    for i in 0..streams {
        tag_count += (read_u32(header, info_at + 4 * i)? >> 29) as usize;
    }
    let mut tags: BTreeMap<u8, (usize, usize)> = BTreeMap::new();
    let mut extent = header_size;
    for i in 0..tag_count {
        let word = read_u64(header, pos + 8 * i)?;
        let rel = (word & 0x0FFF_FFFF) as usize;
        let size = ((word >> 28) & 0x0FFF_FFFF) as usize;
        tags.insert((word >> 56) as u8, (rel, size));
        extent = extent.max(rel + size);
    }
    let blob = data
        .get(offset..offset + extent)
        .ok_or_else(|| anyhow!("truncated ADAT payload"))?;
    let &(desc_rel, _) = tags
        .get(&TAG_DESCRIPTOR)
        .ok_or_else(|| anyhow!("missing 0x48 descriptor"))?;
    let blocks = read_u32(blob, desc_rel)? as usize;
    let chunk = read_u32(blob, desc_rel + 4)? as usize;
    let _count = read_u32(blob, desc_rel + 8)?;
    let _channel_id = read_u32(blob, desc_rel + 12)?;
    let _samples = read_u32(blob, desc_rel + 16)?;
    let _unknown = read_u16(blob, desc_rel + 20)?;
    let _rate = read_u16(blob, desc_rel + 22)?;
    let _codec = *blob
        .get(desc_rel + 24)
        .ok_or_else(|| anyhow!("unexpected end of data at offset {}", desc_rel + 24))?;
    let mode = *blob
        .get(desc_rel + 25)
        .ok_or_else(|| anyhow!("unexpected end of data at offset {}", desc_rel + 25))?;
    let data_rel = tags.get(&TAG_DATA).map(|v| v.0).unwrap_or(0);
    let data_len = tags.get(&TAG_DATA).map(|v| v.1).unwrap_or(0);
    let data_end = (data_rel + data_len).min(blob.len());
    let data_slice = if data_rel <= data_end {
        &blob[data_rel..data_end]
    } else {
        &[]
    };

    let mut packets = Vec::new();
    let mut at = 0usize;
    for index in 0..blocks {
        let size = if index + 1 < blocks {
            chunk
        } else {
            data_len.saturating_sub(chunk.saturating_mul(blocks.saturating_sub(1)))
        };
        let block = data_slice
            .get(at..at + size)
            .filter(|block| block.len() == size)
            .ok_or_else(|| anyhow!("truncated stock data block"))?;
        let subblocks = read_u32(block, 4)? as usize;
        let header = ((24 + 4 * subblocks + BLOCK - 1) / BLOCK) * BLOCK;
        let mut block_pos = header;
        for _ in 0..subblocks {
            let sub = block
                .get(block_pos..block_pos + BLOCK)
                .ok_or_else(|| anyhow!("truncated stock data block"))?;
            let mut q = 0usize;
            while q + 2 <= BLOCK {
                let length = read_u16(sub, q)? as usize;
                if length == 0 {
                    break;
                }
                let end = (q + 2 + length).min(sub.len());
                packets.push(sub[q + 2..end].to_vec());
                q += 2 + length;
            }
            block_pos += BLOCK;
        }
        at += size;
    }
    let markers = if let Some(&(rel, size)) = tags.get(&TAG_MARKERS) {
        let end = (rel + size).min(blob.len());
        if rel <= end {
            blob[rel..end].to_vec()
        } else {
            Vec::new()
        }
    } else {
        Vec::new()
    };
    let mut extra = vec![0u32, 0, 0];
    if flags & 0x20_0000 != 0 {
        let extra_at = 16
            + if flags & 0x1_0000 != 0 {
                2 * streams
            } else {
                0
            };
        extra.clear();
        for i in 0..=streams {
            extra.push(read_u32(blob, extra_at + 4 * i)?);
        }
    }
    Ok(StockAwc {
        channels: mode,
        packets,
        markers,
        extra,
    })
}

pub fn read_stock_awc(data: &[u8]) -> Result<StockAwc> {
    read_stock_awc_at(data, 0)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AwcInfo {
    pub bytes: usize,
    pub blocks: u32,
    pub chunk: u32,
    pub channels: u32,
    pub channel_id: u32,
    pub samples: u32,
    pub rate: u16,
    pub codec: u8,
    pub mode: u8,
    pub markers: BTreeMap<String, usize>,
    #[serde(skip)]
    pub marker_bytes: Vec<u8>,
    pub data_bytes: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_s: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub packets: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub packet_sizes: Option<BTreeMap<usize, usize>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decode_skipped: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decode_rms: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decode_peak: Option<i64>,
}

/// Parse container metadata and marker counts.
pub fn parse_awc_info(data: &[u8]) -> Result<AwcInfo> {
    if data.len() < 16 || &data[..4] != b"ADAT" {
        bail!("not an ADAT container");
    }
    let flags = read_u32(data, 4)?;
    let streams = read_u32(data, 8)? as usize;
    let mut pos = 16usize;
    if flags & 0x40_0000 != 0 {
        pos += 4;
    }
    if flags & 0x1_0000 != 0 {
        pos += 2 * streams;
    }
    if flags & 0x20_0000 != 0 {
        pos += 4 * (streams + 1);
    }
    let info_at = pos;
    pos += 4 * streams;
    let mut tag_count = 0usize;
    for i in 0..streams {
        tag_count += (read_u32(data, info_at + 4 * i)? >> 29) as usize;
    }
    let mut tags: BTreeMap<u8, (usize, usize)> = BTreeMap::new();
    for i in 0..tag_count {
        let word = read_u64(data, pos + 8 * i)?;
        tags.insert(
            (word >> 56) as u8,
            (
                (word & 0x0FFF_FFFF) as usize,
                ((word >> 28) & 0x0FFF_FFFF) as usize,
            ),
        );
    }
    let &(desc_at, _) = tags
        .get(&TAG_DESCRIPTOR)
        .ok_or_else(|| anyhow!("missing 0x48 descriptor"))?;
    let blocks = read_u32(data, desc_at)?;
    let chunk = read_u32(data, desc_at + 4)?;
    let channels = read_u32(data, desc_at + 8)?;
    let channel_id = read_u32(data, desc_at + 12)?;
    let samples = read_u32(data, desc_at + 16)?;
    let _unknown = read_u16(data, desc_at + 20)?;
    let rate = read_u16(data, desc_at + 22)?;
    let codec = *data
        .get(desc_at + 24)
        .ok_or_else(|| anyhow!("unexpected end of data at offset {}", desc_at + 24))?;
    let mode = *data
        .get(desc_at + 25)
        .ok_or_else(|| anyhow!("unexpected end of data at offset {}", desc_at + 25))?;
    let (marker_rel, marker_len) = tags.get(&TAG_MARKERS).copied().unwrap_or((0, 0));
    let mut markers: BTreeMap<String, usize> = BTreeMap::new();
    let mut marker_bytes = Vec::new();
    if marker_len > 0 {
        let end = (marker_rel + marker_len).min(data.len());
        if marker_rel <= end {
            marker_bytes = data[marker_rel..end].to_vec();
        }
        let names = marker_names();
        let mut at = marker_rel;
        while at < marker_rel + marker_len {
            if at + 16 > data.len() {
                break;
            }
            let tag = read_u32(data, at)?;
            let name = names
                .get(&tag)
                .map(|name| name.to_string())
                .unwrap_or_else(|| format!("0x{tag:08x}"));
            *markers.entry(name).or_insert(0) += 1;
            at += 16;
        }
    }
    let data_bytes = tags.get(&TAG_DATA).map(|v| v.1).unwrap_or(0);
    Ok(AwcInfo {
        bytes: data.len(),
        blocks,
        chunk,
        channels,
        channel_id,
        samples,
        rate,
        codec,
        mode,
        markers,
        marker_bytes,
        data_bytes,
        duration_s: None,
        packets: None,
        packet_sizes: None,
        decode_skipped: None,
        decode_rms: None,
        decode_peak: None,
    })
}

/// Decode `path` to interleaved stereo s16 at 48 kHz, optionally `seconds` long.
pub fn decode_to_pcm(path: &Path, seconds: Option<f64>) -> Result<(Vec<u8>, f64)> {
    decode_to_pcm_with_program(path, seconds, None)
}

/// Decode using an explicit ffmpeg executable path when provided.
pub fn decode_to_pcm_with_program(
    path: &Path,
    seconds: Option<f64>,
    program: Option<&Path>,
) -> Result<(Vec<u8>, f64)> {
    let mut command = Command::new(program.unwrap_or_else(|| Path::new("ffmpeg")));
    command.args(["-v", "error", "-i"]);
    command.arg(path);
    command.args([
        "-ar",
        &RATE.to_string(),
        "-ac",
        "2",
        "-f",
        "s16le",
        "-acodec",
        "pcm_s16le",
    ]);
    if let Some(seconds) = seconds {
        command.args(["-af", "apad", "-t", &format!("{seconds:.6}")]);
    }
    command.arg("-");
    crate::media::hide_console_window(&mut command);
    let output = command
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .map_err(|e| anyhow!("failed to run ffmpeg for '{}': {e}", path.display()))?;
    if !output.status.success() {
        let code = output.status.code().unwrap_or(-1);
        bail!("ffmpeg failed for '{}' (exit {code})", path.display());
    }
    let data = output.stdout;
    if data.len() % 4 != 0 {
        bail!("ffmpeg returned a partial stereo frame");
    }
    let frames = data.len() / 4;
    Ok((data, frames as f64 / RATE as f64))
}

/// Collect packet payloads from a single-logical-stream Ogg file.
pub fn ogg_packets(data: &[u8]) -> Vec<Vec<u8>> {
    let mut packets = Vec::new();
    let mut partial = Vec::new();
    let mut at = 0usize;
    while at + 27 <= data.len() && &data[at..at + 4] == b"OggS" {
        let segments = data[at + 26] as usize;
        let table_at = at + 27;
        if table_at + segments > data.len() {
            break;
        }
        let table = &data[table_at..table_at + segments];
        let body_at = table_at + segments;
        let body_len: usize = table.iter().map(|v| *v as usize).sum();
        if body_at + body_len > data.len() {
            break;
        }
        let mut pos = body_at;
        for &segment in table {
            let segment = segment as usize;
            partial.extend_from_slice(&data[pos..pos + segment]);
            pos += segment;
            if segment < 255 {
                packets.push(std::mem::take(&mut partial));
            }
        }
        at = body_at + body_len;
    }
    packets
}

fn run_ffmpeg_with_input(mut command: Command, input: &[u8]) -> Result<(i32, Vec<u8>, Vec<u8>)> {
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    crate::media::hide_console_window(&mut command);
    let mut child = command
        .spawn()
        .map_err(|e| anyhow!("failed to run ffmpeg: {e}"))?;
    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| anyhow!("ffmpeg stdin unavailable"))?;
    let (output, write_result) = std::thread::scope(|scope| {
        let writer = scope.spawn(move || {
            let result = stdin.write_all(input);
            drop(stdin);
            result
        });
        let output = child.wait_with_output();
        let write_result = writer.join().unwrap_or_else(|_| Ok(()));
        (output, write_result)
    });
    let output = output.map_err(|e| anyhow!("failed to wait for ffmpeg: {e}"))?;
    write_result.map_err(|e| anyhow!("failed to write PCM to ffmpeg: {e}"))?;
    let code = output.status.code().unwrap_or(-1);
    Ok((code, output.stdout, output.stderr))
}

/// Encode through ffmpeg's libopus encoder (the portable fallback path).
pub fn encode_packets_ffmpeg(pcm: &[u8], bitrate: u32, vbr: bool) -> Result<Vec<Vec<u8>>> {
    encode_packets_ffmpeg_with_program(pcm, bitrate, vbr, None)
}

/// Encode through an explicit ffmpeg executable path when provided.
pub fn encode_packets_ffmpeg_with_program(
    pcm: &[u8],
    bitrate: u32,
    vbr: bool,
    program: Option<&Path>,
) -> Result<Vec<Vec<u8>>> {
    let mut frames = pcm.len() / 4;
    frames -= frames % FRAME;
    let expected = frames / FRAME;
    let mut command = Command::new(program.unwrap_or_else(|| Path::new("ffmpeg")));
    command.args([
        "-v",
        "error",
        "-f",
        "s16le",
        "-ar",
        &RATE.to_string(),
        "-ac",
        "2",
        "-i",
        "pipe:0",
        "-c:a",
        "libopus",
        "-b:a",
        &bitrate.to_string(),
        "-vbr",
        if vbr { "on" } else { "off" },
        "-frame_duration",
        "20",
        "-application",
        "audio",
        "-compression_level",
        "10",
        "-f",
        "ogg",
        "pipe:1",
    ]);
    let (code, stdout, stderr) = run_ffmpeg_with_input(command, pcm)?;
    if code != 0 {
        let detail = String::from_utf8_lossy(&stderr).trim().to_string();
        bail!(
            "ffmpeg libopus encode failed: {}",
            if detail.is_empty() {
                code.to_string()
            } else {
                detail
            }
        );
    }
    let mut packets = ogg_packets(&stdout);
    if packets.first().is_some_and(|p| p.starts_with(b"OpusHead")) {
        packets.remove(0);
    }
    if packets.first().is_some_and(|p| p.starts_with(b"OpusTags")) {
        packets.remove(0);
    }
    if packets.len() < expected {
        bail!(
            "ffmpeg returned {} Opus packets, expected {expected}",
            packets.len()
        );
    }
    packets.truncate(expected);
    Ok(packets)
}

#[derive(Debug, Clone)]
pub struct AwcEncodeOptions {
    pub name: String,
    pub seconds: Option<f64>,
    pub bitrate: u32,
    pub vbr: bool,
    pub extra: Vec<u32>,
    pub descriptor_unknown: u16,
    pub track_id: Option<i64>,
    pub bpm: Option<f64>,
    pub beats_s: Vec<f64>,
    pub beat_sections: Option<Vec<(f64, u32)>>,
    pub energy: Vec<(String, f64)>,
    pub intro_s: Option<f64>,
    pub outro_s: Option<f64>,
    pub dj_s: Vec<f64>,
    pub beat_offset_s: f64,
}

impl Default for AwcEncodeOptions {
    fn default() -> Self {
        AwcEncodeOptions {
            name: String::new(),
            seconds: None,
            bitrate: 128_000,
            vbr: true,
            extra: vec![0, 0, 0],
            descriptor_unknown: 0x11,
            track_id: None,
            bpm: None,
            beats_s: Vec::new(),
            beat_sections: None,
            energy: Vec::new(),
            intro_s: None,
            outro_s: None,
            dj_s: Vec::new(),
            beat_offset_s: 0.0,
        }
    }
}

/// Encode an audio file into an AWC container plus the encoded duration.
pub fn encode_awc_from_audio_with_duration(
    path: &Path,
    options: &AwcEncodeOptions,
) -> Result<(Vec<u8>, f64)> {
    encode_awc_from_audio_with_duration_with_program(path, options, None)
}

/// Encode with explicit ffmpeg program path when provided.
pub fn encode_awc_from_audio_with_duration_with_program(
    path: &Path,
    options: &AwcEncodeOptions,
    program: Option<&Path>,
) -> Result<(Vec<u8>, f64)> {
    let (pcm, _decoded_seconds) = decode_to_pcm_with_program(path, options.seconds, program)?;
    let packets = encode_packets_ffmpeg_with_program(&pcm, options.bitrate, options.vbr, program)?;
    let mut frames = pcm.len() / 4;
    frames -= frames % FRAME;
    let channel_id = joaat(&options.name) & 0x1FFF_FFFF;
    let duration_s = frames as f64 / RATE as f64;

    let section_list: Vec<(f64, u32)> = match &options.beat_sections {
        Some(sections) => sections.clone(),
        None => {
            if !options.beats_s.is_empty() {
                let mut list = Vec::new();
                let mut index = 0usize;
                while index < options.beats_s.len() {
                    let stop = (index + 64).min(options.beats_s.len());
                    let count = stop - index;
                    if count == 0 {
                        break;
                    }
                    list.push((options.beats_s[index], count as u32));
                    index = stop;
                }
                list
            } else {
                let section_bpm = match options.bpm {
                    Some(bpm) if bpm > 0.0 => bpm,
                    _ => 120.0,
                };
                let step = 60.0 / section_bpm;
                let total_beats = ((duration_s / step + 1e-9).floor() as i64).max(1) as u32;
                let mut list = Vec::new();
                let mut beat = 0u32;
                while beat < total_beats {
                    let count = (total_beats - beat).min(64);
                    list.push((beat as f64 * step, count));
                    beat += count;
                }
                let end = (total_beats as f64 * step).min(duration_s);
                if let Some(last) = list.last().copied() {
                    if last.0 + 1e-6 < end {
                        list.push((end, 1));
                    }
                }
                list
            }
        }
    };
    let mut beat_section_frames = Vec::new();
    for (when, count) in section_list {
        let position = py_round((options.beat_offset_s + when) * RATE as f64) as i64;
        let position = position.clamp(0, frames as i64) as u32;
        beat_section_frames.push((position, count.max(1)));
    }
    let energy_frames: Vec<(String, u32)> = if !options.energy.is_empty() {
        options
            .energy
            .iter()
            .map(|(level, at)| {
                let position = py_round(at * RATE as f64) as i64;
                (level.clone(), position.clamp(0, frames as i64) as u32)
            })
            .collect()
    } else {
        vec![
            ("LOW".to_string(), 0),
            ("MEDIUM".to_string(), (frames / 3) as u32),
            ("HIGH".to_string(), (2 * frames / 3) as u32),
        ]
    };
    let intro_frames = match options.intro_s {
        None => 24_000,
        Some(intro) => {
            let position = py_round(intro * RATE as f64) as i64;
            position.clamp(0, frames as i64) as u32
        }
    };
    let outro_frames = options.outro_s.map(|outro| {
        let position = py_round(outro * RATE as f64) as i64;
        position.clamp(0, frames as i64) as u32
    });
    let dj_frames: Vec<u32> = options
        .dj_s
        .iter()
        .map(|at| {
            let position = py_round(at * RATE as f64) as i64;
            position.clamp(0, frames as i64) as u32
        })
        .collect();
    let marker_track_id = options.track_id.unwrap_or(channel_id as i64);
    let markers = song_markers(
        frames as u32,
        &SongMarkerOptions {
            track_id: Some(marker_track_id),
            intro_frames,
            outro_frames,
            energy: &energy_frames,
            beats: &[],
            beat_sections: &beat_section_frames,
            dj: &dj_frames,
        },
    )?;
    let blob = build_music_awc(
        &options.name,
        &packets,
        2,
        &MusicAwcOptions {
            samples: Some((frames as u32).wrapping_mul(2)),
            markers,
            extra: options.extra.clone(),
            descriptor_unknown: options.descriptor_unknown,
            chunk_bytes: CHUNK as u32,
        },
    )?;
    Ok((blob, duration_s))
}

/// Encode an audio file into an AWC container.
pub fn encode_awc_from_audio(path: &Path, options: &AwcEncodeOptions) -> Result<Vec<u8>> {
    Ok(encode_awc_from_audio_with_duration(path, options)?.0)
}
