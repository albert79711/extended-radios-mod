#![allow(dead_code)]

use std::io::Write;

use flate2::write::{DeflateEncoder, ZlibEncoder};
use flate2::Compression;
use radios_core::native::resource::joaat;

fn write_u32(buf: &mut [u8], at: usize, value: u32) {
    buf[at..at + 4].copy_from_slice(&value.to_le_bytes());
}

fn write_u64(buf: &mut [u8], at: usize, value: u64) {
    buf[at..at + 8].copy_from_slice(&value.to_le_bytes());
}

fn push_u32(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_le_bytes());
}

pub struct DemoResources {
    pub family86: Vec<u8>,
    pub family166: Vec<u8>,
    pub station_key: u32,
    pub provider_key: u32,
    pub wave_key: u32,
    pub bank_key: u32,
    pub slot_key: u32,
    pub wrapper_key: u32,
    pub tag_key: u32,
    pub wrapper_row: u32,
    pub handle: u32,
    pub duration_ms: u32,
    pub stream_name_id: u32,
    pub channel_hash: u32,
    pub tag_label: &'static str,
}

pub fn make_demo_resources() -> DemoResources {
    let group_key = 0x2BE4_2A81u32;
    let provider_key = 0xA9EF_8616u32;
    let wave_key = 0xB8E3_A66Du32;
    let bank_key = joaat("COOTIES");
    let slot_key = joaat("TEST_SLOT");
    let wrapper_key = joaat("TEST_WRAPPER");
    let tag_key = joaat("TEST_TAG");
    let station_key = 0x8929_0E4Eu32;
    let duration_ms = 215_000u32;
    let stream_name_id = 0x1234_5678u32;
    let channel_hash = joaat("cooties");
    let tag_label = "ART01";

    let mut provider = vec![0u8; 25];
    provider[..5].copy_from_slice(&[0x08, 0x0b, 0x00, 0x01, 0x02]);
    provider[15..19].copy_from_slice(&duration_ms.to_le_bytes());
    let mut wave = vec![0u8; 21];
    wave[..2].copy_from_slice(&[0x0c, 0x00]);
    wave[2..6].copy_from_slice(&stream_name_id.to_le_bytes());
    wave[6..10].copy_from_slice(&channel_hash.to_le_bytes());
    let mut region = provider.clone();
    region.extend_from_slice(&wave);
    let mut pairs = vec![(provider_key, 0usize), (wave_key, provider.len())];
    pairs.sort_by_key(|item| (item.0 & 0xFF, item.0));
    let rows = vec![(wave_key, 2u32)];
    let locations = vec![8 + 21usize];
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
    let station_len = 76usize;
    let data_size = station_off + station_len;
    let mut region = vec![0u8; data_size];
    region[group_off] = 28;
    write_u32(&mut region, group_off + 8, group_key);

    region[bank_off] = 12;
    write_u32(&mut region, bank_off + 8, bank_key);
    region[bank_off + 12..bank_off + 12 + b"COOTIES".len()].copy_from_slice(b"COOTIES");
    region[bank_off + 12 + b"COOTIES".len()] = 0;
    write_u32(&mut region, bank_off + 0x60, 1);
    write_u32(&mut region, bank_off + 0x64, 3);

    region[slot_off] = 15;
    write_u32(&mut region, slot_off + 8, slot_key);
    write_u32(&mut region, slot_off + 12, 2);
    write_u32(&mut region, slot_off + 16, 1);

    region[tag_off] = 7;
    write_u32(&mut region, tag_off + 8, tag_key);
    region[tag_off + 5..tag_off + 5 + tag_label.len()].copy_from_slice(tag_label.as_bytes());
    region[tag_off + 5 + tag_label.len()] = 0;
    write_u32(&mut region, tag_off + 0x48, 0x1234);

    region[wrapper_off] = 17;
    write_u32(&mut region, wrapper_off + 8, 0);
    write_u32(&mut region, wrapper_off + 72, 1);
    write_u32(&mut region, wrapper_off + 76, 4);

    region[station_off] = 16;
    region[station_off + 1] = 0;
    write_u32(&mut region, station_off + 60, 1);
    write_u32(&mut region, station_off + 64, 5);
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

    DemoResources {
        family86,
        family166,
        station_key,
        provider_key,
        wave_key,
        bank_key,
        slot_key,
        wrapper_key,
        tag_key,
        wrapper_row: 5,
        handle: 0x0020_0005,
        duration_ms,
        stream_name_id,
        channel_hash,
        tag_label,
    }
}

const FILE_TABLE: u64 = 0x33F7_0DFA_F2C5_0989;
const HASH64_TABLE: u64 = 0x73BC_B72D_CE74_F11F;
const HASH32_TABLE: u64 = 0xB707_6B62_45D3_5FB5;
const COMPACT_FILE_TABLE: u64 = 0xBA18_0AFB_232D_1B4B;
const CHUNK_TABLE: u64 = 0xE0C1_2D7A_5D48_84C5;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Layout {
    File24,
    Compact,
}

pub enum Payload {
    Raw(Vec<u8>),
    RawDeflate(Vec<u8>),
    Chunks(Vec<(Vec<u8>, u8)>), // (decoded bytes, codec 0 raw / 3 zlib)
    Empty,
}

pub struct ArchiveEntry {
    pub layout: Layout,
    pub kind_type: u8,
    pub payload: Payload,
}

impl ArchiveEntry {
    pub fn empty_file() -> Self {
        ArchiveEntry {
            layout: Layout::File24,
            kind_type: 1,
            payload: Payload::Empty,
        }
    }
    pub fn raw_file(data: &[u8]) -> Self {
        ArchiveEntry {
            layout: Layout::File24,
            kind_type: 1,
            payload: Payload::Raw(data.to_vec()),
        }
    }
    pub fn raw_archive(data: &[u8]) -> Self {
        ArchiveEntry {
            layout: Layout::File24,
            kind_type: 0,
            payload: Payload::Raw(data.to_vec()),
        }
    }
}

fn align16(value: usize) -> usize {
    (value + 15) & !15
}

struct PreparedEntry {
    layout: Layout,
    kind_type: u8,
    size: u64,
    stored: Vec<u8>,
    chunk_array: Option<Vec<u8>>,
    chunk_count: u16,
    profile: u8,
}

fn prepare_entry(entry: &ArchiveEntry) -> PreparedEntry {
    match &entry.payload {
        Payload::Empty => PreparedEntry {
            layout: entry.layout,
            kind_type: entry.kind_type,
            size: 0,
            stored: Vec::new(),
            chunk_array: None,
            chunk_count: 0,
            profile: 0,
        },
        Payload::Raw(data) => {
            let mut stored = data.clone();
            let padded = align16(stored.len().max(1));
            stored.resize(padded, 0);
            if data.is_empty() {
                stored.clear();
            }
            PreparedEntry {
                layout: entry.layout,
                kind_type: entry.kind_type,
                size: data.len() as u64,
                stored,
                chunk_array: None,
                chunk_count: 0,
                profile: 0,
            }
        }
        Payload::RawDeflate(data) => {
            let mut encoder = DeflateEncoder::new(Vec::new(), Compression::default());
            encoder.write_all(data).unwrap();
            let compressed = encoder.finish().unwrap();
            let mut stored = compressed;
            let padded = align16(stored.len());
            stored.resize(padded, 0);
            assert!(stored.len() < data.len(), "deflate payload should shrink");
            PreparedEntry {
                layout: entry.layout,
                kind_type: entry.kind_type,
                size: data.len() as u64,
                stored,
                chunk_array: None,
                chunk_count: 0,
                profile: 0,
            }
        }
        Payload::Chunks(chunks) => {
            let profile = 3u8;
            let prefix = if entry.layout == Layout::Compact { 16usize } else { 0 };
            let mut stored = vec![0u8; prefix];
            let mut total_size = 0u64;
            let mut words: Vec<u8> = Vec::new();
            for (data, codec) in chunks {
                let encoded = match codec {
                    0 => data.clone(),
                    3 => {
                        let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
                        encoder.write_all(data).unwrap();
                        encoder.finish().unwrap()
                    }
                    other => panic!("unsupported synthetic codec {other}"),
                };
                let read_size = encoded.len() as u64;
                let size = data.len() as u64;
                assert!(size <= 65_536 && read_size <= 65_536);
                let word = (((65_536 - read_size) & 0xFFFF) << 16)
                    | ((65_536 - size) & 0xFFFF)
                    | ((*codec as u64) << 60);
                words.extend_from_slice(&word.to_le_bytes());
                assert_eq!(stored.len() % 16, 0);
                stored.extend_from_slice(&encoded);
                total_size += size;
                let padded = align16(stored.len());
                stored.resize(padded, 0);
            }
            if stored.is_empty() {
                stored.resize(16, 0);
            } else if stored.len() % 16 != 0 {
                let padded = align16(stored.len());
                stored.resize(padded, 0);
            }
            PreparedEntry {
                layout: entry.layout,
                kind_type: entry.kind_type,
                size: total_size,
                stored,
                chunk_array: Some(words),
                chunk_count: chunks.len() as u16,
                profile,
            }
        }
    }
}

/// Build a plaintext RPF9 archive for tests.
pub fn build_plain_archive(entries: &[ArchiveEntry]) -> Vec<u8> {
    let rows = entries.len();
    assert!(rows > 0);
    let width = 4usize;
    let table_count = 5usize;
    let fixed_count = table_count;

    let prepared: Vec<PreparedEntry> = entries.iter().map(prepare_entry).collect();

    let descriptors_len = table_count * 24;
    let matrix_len = rows * fixed_count * width;
    let data_base = (descriptors_len + matrix_len + 7) & !7;

    let file_off = 0usize;
    let file_len = rows * 24;
    let compact_off = file_off + file_len;
    let compact_len = rows * 20;
    let hash64_off = compact_off + compact_len;
    let hash64_len = rows * 8;
    let hash32_off = hash64_off + hash64_len;
    let hash32_len = rows * 4;
    let chunk_off = hash32_off + hash32_len;
    let chunk_len = rows * 8;
    let table_region_len = chunk_off + chunk_len;
    let chunk_arrays_start = data_base + table_region_len;

    // Directory length includes table region plus chunk arrays; payload starts
    // at an aligned file offset after the 64-byte header.
    let mut chunk_arrays = Vec::new();
    let mut chunk_descriptor_rel: Vec<Option<u32>> = vec![None; rows];
    for (row, entry) in prepared.iter().enumerate() {
        if let Some(words) = &entry.chunk_array {
            let descriptor_pos = data_base + chunk_off + row * 8;
            let array_pos = chunk_arrays_start + chunk_arrays.len();
            let relative = (array_pos - descriptor_pos) as u32;
            chunk_descriptor_rel[row] = Some(relative);
            chunk_arrays.extend_from_slice(words);
        }
    }
    let raw_dir_len = chunk_arrays_start + chunk_arrays.len();
    let directory_padded_len = align16(64 + raw_dir_len) - 64;
    let payload_start = 64 + directory_padded_len;
    assert_eq!(payload_start % 16, 0);

    let mut payload_offsets = Vec::with_capacity(rows);
    let mut payload_cursor = payload_start;
    for entry in &prepared {
        payload_offsets.push(payload_cursor);
        payload_cursor += entry.stored.len();
    }
    let payload_total_len = payload_cursor - payload_start;

    let mut archive = vec![0u8; payload_start + payload_total_len];
    archive[..4].copy_from_slice(b"9FPR");
    write_u32(&mut archive, 4, payload_start as u32); // index_size
    write_u32(&mut archive, 8, payload_start as u32); // field_08
    write_u32(&mut archive, 12, 0); // field_0c
    archive[32..34].copy_from_slice(&(table_count as u16).to_le_bytes());
    archive[34..36].copy_from_slice(&0u16.to_le_bytes());
    write_u32(&mut archive, 36, rows as u32); // field_24
    write_u32(&mut archive, 44, 4); // field_2c mode 0 width 4

    let mut directory = vec![0u8; directory_padded_len];
    // Descriptors.
    let descriptors = [
        (FILE_TABLE, rows as u32, file_off as u32, 24u32),
        (COMPACT_FILE_TABLE, rows as u32, compact_off as u32, 20u32),
        (HASH64_TABLE, rows as u32, hash64_off as u32, 8u32),
        (HASH32_TABLE, rows as u32, hash32_off as u32, 4u32),
        (CHUNK_TABLE, rows as u32, chunk_off as u32, 8u32),
    ];
    for (index, (identifier, count, offset, record_size)) in descriptors.iter().enumerate() {
        let at = index * 24;
        write_u64(&mut directory, at, *identifier);
        write_u32(&mut directory, at + 8, *count);
        write_u32(&mut directory, at + 12, *offset);
        write_u32(&mut directory, at + 16, *record_size);
        write_u32(&mut directory, at + 20, 0);
    }
    let missing = 0xFFFF_FFFFu32;
    // Row mappings.
    for row in 0..rows {
        let at = descriptors_len + row * fixed_count * width;
        let chunk_selected = if prepared[row].chunk_array.is_some() {
            row as u32
        } else {
            missing
        };
        let mapping = [
            if prepared[row].layout == Layout::File24 { row as u32 } else { missing },
            if prepared[row].layout == Layout::Compact { row as u32 } else { missing },
            row as u32,
            row as u32,
            chunk_selected,
        ];
        for (col, value) in mapping.iter().enumerate() {
            write_u32(&mut directory, at + col * width, *value);
        }
    }
    // Record tables.
    for (row, entry) in prepared.iter().enumerate() {
        let offset = payload_offsets[row] as u64;
        let stored = entry.stored.len() as u64;
        let size = entry.size;
        if entry.layout == Layout::File24 {
            let at = data_base + file_off + row * 24;
            let w0 = ((offset / 16) & ((1u64 << 40) - 1))
                | ((entry.kind_type as u64 & 0xFF) << 40);
            let w1 = (stored / 16) & ((1u64 << 40) - 1);
            let w2 = size & ((1u64 << 44) - 1);
            write_u64(&mut directory, at, w0);
            write_u64(&mut directory, at + 8, w1);
            write_u64(&mut directory, at + 16, w2);
        } else {
            let at = data_base + compact_off + row * 20;
            let system = size & 0xFFFF_FFF0;
            let remainder = size - system;
            assert_eq!(remainder, 0, "compact synthetic sizes must be 16-byte multiples");
            write_u32(&mut directory, at, system as u32);
            write_u32(&mut directory, at + 4, 0);
            write_u32(&mut directory, at + 8, (stored / 16) as u32);
            write_u32(&mut directory, at + 12, (offset / 16) as u32);
            write_u32(&mut directory, at + 16, entry.kind_type as u32);
        }
        let hash_at = data_base + hash64_off + row * 8;
        write_u64(&mut directory, hash_at, 0x1111_0000_0000_0000u64 + row as u64);
        let hash32_at = data_base + hash32_off + row * 4;
        write_u32(&mut directory, hash32_at, 0xA000_0000u32 + row as u32);
        if let (Some(relative), Some(_words)) = (chunk_descriptor_rel[row], &entry.chunk_array) {
            let at = data_base + chunk_off + row * 8;
            write_u32(&mut directory, at, relative);
            let packed = (entry.chunk_count as u32) | ((entry.profile as u32) << 24);
            write_u32(&mut directory, at + 4, packed);
        }
    }
    directory[chunk_arrays_start..chunk_arrays_start + chunk_arrays.len()]
        .copy_from_slice(&chunk_arrays);

    archive[64..payload_start].copy_from_slice(&directory);
    let mut payload_at = payload_start;
    for entry in &prepared {
        archive[payload_at..payload_at + entry.stored.len()].copy_from_slice(&entry.stored);
        payload_at += entry.stored.len();
    }
    archive
}

/// Build an archive with a nested archive at root entry 14 containing
/// family86.bin at entry 6 and family166.bin at entry 15.
pub fn build_stock_archive(family86: &[u8], family166: &[u8]) -> (Vec<u8>, Vec<ArchiveEntry>) {
    let mut inner_entries: Vec<ArchiveEntry> = (0..16).map(|_| ArchiveEntry::empty_file()).collect();
    inner_entries[6] = ArchiveEntry::raw_file(family86);
    inner_entries[15] = ArchiveEntry::raw_file(family166);
    let inner = build_plain_archive(&inner_entries);

    let mut outer_entries: Vec<ArchiveEntry> = (0..15).map(|_| ArchiveEntry::empty_file()).collect();
    outer_entries[14] = ArchiveEntry::raw_archive(&inner);
    let outer = build_plain_archive(&outer_entries);
    (outer, inner_entries)
}
