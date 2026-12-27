//! Minimal pure-Rust RPF9 reader and stock audio-config extractor.
//!
//! This ports the subset of `tools/rpf_audio.py` needed by the builder:
//! RPF9 header/table/directory parsing, directory decryption using public
//! key/table material read from a caller-supplied title executable, member
//! chunk maps (profiles 2, 3 and 4) with raw/zlib codecs, and extraction of
//! the nested audio-config archive's family-86/166 resources.
//!
//! No game key material, executable bytes or lookup tables are embedded here.
//! The cipher tables, key blobs and IV are read from the title executable at
//! runtime.

use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use flate2::{Decompress, FlushDecompress, Status};
use sha2::{Digest, Sha256};

pub const MAGIC: &[u8; 4] = b"9FPR";
pub const HEADER_SIZE: u64 = 64;
pub const DEFAULT_MAX_ENTRIES: u64 = 1_000_000;
pub const DEFAULT_MAX_DIRECTORY_BYTES: u64 = 256 * 1024 * 1024;
pub const DEFAULT_MAX_OUTPUT_BYTES: u64 = 64 * 1024 * 1024;
pub const DEFAULT_MAX_STORED_BYTES: u64 = 64 * 1024 * 1024;
pub const DEFAULT_MAX_CHUNKS: u64 = 65_536;

const FILE_TABLE: u64 = 0x33F7_0DFA_F2C5_0989;
const HASH64_TABLE: u64 = 0x73BC_B72D_CE74_F11F;
const HASH32_TABLE: u64 = 0xB707_6B62_45D3_5FB5;
const COMPACT_FILE_TABLE: u64 = 0xBA18_0AFB_232D_1B4B;
const CHUNK_TABLE: u64 = 0xE0C1_2D7A_5D48_84C5;
const CONTEXT_TABLE: u64 = 0x2860_30A3_58A7_89FB;

// Public format facts: offsets in a compatible title executable and a digest
// of the expected public cipher tables (no key bytes or IV are stored here).
const KEY_FILE_OFFSET: u64 = 0x066E_4940;
const KEY_COUNT: usize = 22;
const KEY_STRIDE: u64 = 0x1100;
const TABLE_FILE_OFFSET: u64 = 100_883_760;
const TABLE_BYTES: usize = 0x5000;
const TABLE_FINGERPRINT: &str =
    "39dff6172873bac1b93b0aa26d2e31146404f3f40c2261492c9c45b313f1e38e";
const IV_FINGERPRINTS: [&str; 2] = [
    "6158bcbbbbc35b66f7f8298735ab7d49e5595286c11dd180c52c6ff2cffe91a3",
    "70ad3893679946abe55fa553f19856c1f81401bee02380885084a418c64ff2e3",
];
const MAX_BOOTSTRAP_RECORDS: u64 = 32;

// Algorithm permutation, not cipher material.
const ROUND_TAPS: [[(usize, usize, u32); 4]; 4] = [
    [(10, 2, 8), (13, 3, 16), (0, 0, 24), (7, 1, 0)],
    [(1, 0, 16), (14, 3, 8), (4, 1, 24), (11, 2, 0)],
    [(5, 1, 16), (2, 0, 8), (8, 2, 24), (15, 3, 0)],
    [(9, 2, 16), (6, 1, 8), (12, 3, 24), (3, 0, 0)],
];

fn rpf_err(code: &str, message: impl Into<String>) -> anyhow::Error {
    anyhow!("{code}: {}", message.into())
}

fn read_exact_at(file: &mut File, offset: u64, length: u64, what: &str) -> Result<Vec<u8>> {
    let length_usize = usize::try_from(length)
        .map_err(|_| rpf_err("rpf9.truncated", format!("{what} is too large")))?;
    file.seek(SeekFrom::Start(offset))
        .with_context(|| format!("rpf9.truncated: cannot seek to {what}"))?;
    let mut raw = vec![0u8; length_usize];
    let got = file
        .read(&mut raw)
        .with_context(|| format!("rpf9.truncated: cannot read {what}"))?;
    if got != length_usize {
        return Err(rpf_err(
            "rpf9.truncated",
            format!("truncated {what}: expected {length_usize} bytes, got {got}"),
        ));
    }
    Ok(raw)
}

fn u16_at(raw: &[u8], at: usize) -> Option<u16> {
    let slice = raw.get(at..at + 2)?;
    Some(u16::from_le_bytes([slice[0], slice[1]]))
}

fn u32_at(raw: &[u8], at: usize) -> Option<u32> {
    let slice = raw.get(at..at + 4)?;
    Some(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn u64_at(raw: &[u8], at: usize) -> Option<u64> {
    let slice = raw.get(at..at + 8)?;
    Some(u64::from_le_bytes([
        slice[0], slice[1], slice[2], slice[3], slice[4], slice[5], slice[6], slice[7],
    ]))
}

fn align8(value: u64) -> u64 {
    (value + 7) & !7
}

fn align16(value: u64) -> u64 {
    (value + 15) & !15
}

fn sha256_hex(data: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(data);
    hex::encode(hasher.finalize())
}

#[derive(Debug, Clone)]
pub struct RpfLimits {
    pub max_entries: u64,
    pub max_directory_bytes: u64,
    pub max_output_bytes: u64,
    pub max_stored_bytes: u64,
    pub max_chunks: u64,
}

impl Default for RpfLimits {
    fn default() -> Self {
        RpfLimits {
            max_entries: DEFAULT_MAX_ENTRIES,
            max_directory_bytes: DEFAULT_MAX_DIRECTORY_BYTES,
            max_output_bytes: DEFAULT_MAX_OUTPUT_BYTES,
            max_stored_bytes: DEFAULT_MAX_STORED_BYTES,
            max_chunks: DEFAULT_MAX_CHUNKS,
        }
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct RpfHeader {
    pub index_size: u32,
    pub field_08: u32,
    pub field_0c: u32,
    pub field_10: u32,
    pub field_14: u32,
    pub field_18: u32,
    pub field_1c: u32,
    pub field_20: u32,
    pub field_22: u32,
    pub field_24: u32,
    pub field_28: u32,
    pub field_2c: u32,
    pub field_30: u32,
    pub field_34: u32,
    pub field_38: u32,
    pub field_3c: u32,
}

#[derive(Debug, Clone, Copy)]
pub struct RpfTable {
    pub identifier: u64,
    pub count: u32,
    pub offset: u32,
    pub record_size: u32,
    pub field_14: u32,
}

#[derive(Debug, Clone)]
pub struct RpfEntry {
    pub index: usize,
    pub kind: String,
    pub offset: u64,
    pub stored_size: u64,
    pub size: Option<u64>,
    pub kind_type: u8,
    pub hash64: Option<String>,
    pub hash32: Option<String>,
    pub table_indices: Vec<Option<u32>>,
    pub raw_file_words: Vec<u64>,
    pub record_layout: String,
    pub size_hint: Option<u32>,
    pub system_size: Option<u64>,
}

#[derive(Debug, Clone)]
pub struct RpfDirectory {
    pub path: PathBuf,
    pub start: u64,
    pub length: u64,
    pub header: RpfHeader,
    pub tables: Vec<RpfTable>,
    pub entries: Vec<RpfEntry>,
    pub encrypted: bool,
    pub directory_key_index: Option<usize>,
}

#[derive(Debug, Clone)]
pub struct RpfMemberResult {
    pub output: PathBuf,
    pub entry_index: usize,
    pub size: u64,
    pub sha256: String,
}

#[derive(Debug, Clone)]
pub struct RpfStockResult {
    pub audio_rpf: PathBuf,
    pub nested_offset: u64,
    pub nested_size: u64,
    pub family86: RpfMemberResult,
    pub family166: RpfMemberResult,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StockConfig {
    pub audio_rpf: PathBuf,
    pub nested_offset: u64,
    pub nested_size: u64,
    pub family86_path: PathBuf,
    pub family166_path: PathBuf,
    pub family86_sha256: String,
    pub family166_sha256: String,
    pub family86_size: u64,
    pub family166_size: u64,
}

fn parse_header(raw: &[u8]) -> Result<RpfHeader> {
    if raw.len() != HEADER_SIZE as usize {
        return Err(rpf_err("rpf9.header", "RPF9 header must contain 64 bytes"));
    }
    if &raw[..4] != MAGIC {
        return Err(rpf_err(
            "rpf9.magic",
            format!("unsupported archive magic: {:?}", &raw[..4]),
        ));
    }
    let get32 = |at: usize| -> Result<u32> {
        u32_at(raw, at).ok_or_else(|| rpf_err("rpf9.header", "truncated RPF9 header"))
    };
    Ok(RpfHeader {
        index_size: get32(4)?,
        field_08: get32(8)?,
        field_0c: get32(12)?,
        field_10: get32(16)?,
        field_14: get32(20)?,
        field_18: get32(24)?,
        field_1c: get32(28)?,
        field_20: u16_at(raw, 32).ok_or_else(|| rpf_err("rpf9.header", "truncated header"))?
            as u32,
        field_22: u16_at(raw, 34).ok_or_else(|| rpf_err("rpf9.header", "truncated header"))?
            as u32,
        field_24: get32(36)?,
        field_28: get32(40)?,
        field_2c: get32(44)?,
        field_30: get32(48)?,
        field_34: get32(52)?,
        field_38: get32(56)?,
        field_3c: get32(60)?,
    })
}

fn archive_span(
    path: &Path,
    start: u64,
    length: Option<u64>,
) -> Result<(u64, u64)> {
    let size = fs::metadata(path)
        .with_context(|| format!("rpf9.span: cannot stat archive {}", path.display()))?
        .len();
    if start > size {
        return Err(rpf_err("rpf9.span", "archive start exceeds file size"));
    }
    let length = match length {
        Some(length) => length,
        None => size - start,
    };
    if length < HEADER_SIZE {
        return Err(rpf_err(
            "rpf9.span",
            "archive length must be at least 64 bytes",
        ));
    }
    if length > size - start {
        return Err(rpf_err("rpf9.span", "archive span exceeds file size"));
    }
    Ok((start, length))
}

fn bootstrap_extent(header: &RpfHeader) -> Result<u64> {
    let count = (header.field_18 >> 16) as u64;
    if !(4..=MAX_BOOTSTRAP_RECORDS).contains(&count) {
        return Err(rpf_err(
            "rpf9.bootstrap.profile_unsupported",
            "unsupported encrypted bootstrap record count",
        ));
    }
    Ok(align16(count * 8))
}

fn directory_shape(header: &RpfHeader, encrypted: bool) -> Result<(u64, u32, u32)> {
    let table_count = header.field_20;
    let row_count = header.field_24;
    let width = header.field_2c & 0xFF;
    if !(1..=256).contains(&table_count) || !matches!(width, 1 | 2 | 4) {
        return Err(rpf_err(
            "rpf9.header.dimensions_unsupported",
            "unsupported directory dimensions or index width",
        ));
    }
    if row_count as u64 >= (1u64 << (8 * width)) {
        return Err(rpf_err(
            "rpf9.header.dimensions_unsupported",
            "directory row count exceeds the supported index width",
        ));
    }
    if header.field_22 >= table_count {
        return Err(rpf_err(
            "rpf9.header.profile_unsupported",
            "unsupported parameter column count",
        ));
    }
    let fixed_count = table_count - header.field_22;
    let mode = (header.field_2c >> 16) & 0xFF;
    let anchor = if encrypted {
        if mode != 9
            || header.field_30 < 16
            || header.field_30 % 16 != 0
            || header.field_1c == 0
            || header.field_1c % 16 != 0
            || header.field_30 > header.field_1c
        {
            return Err(rpf_err(
                "rpf9.header.profile_unsupported",
                "unsupported encrypted directory framing profile",
            ));
        }
        header.field_1c as u64 + bootstrap_extent(header)?
    } else {
        if !matches!(mode, 0 | 2 | 8) {
            return Err(rpf_err(
                "rpf9.header.mode_unsupported",
                "unsupported plain directory mode in field_2c",
            ));
        }
        if header.field_1c != 0 || header.field_30 != 0 {
            return Err(rpf_err(
                "rpf9.header.profile_unsupported",
                "unsupported plain directory prefix profile",
            ));
        }
        0
    };
    if header.field_22 != 0 {
        let parameter_bytes = header.index_size.checked_sub(header.field_08).ok_or_else(
            || rpf_err("rpf9.header.parameter_bounds", "parameter column span disagrees"),
        )? as u64;
        let index_minimum = align8(
            row_count as u64 * header.field_22 as u64 * width as u64,
        );
        if parameter_bytes < index_minimum {
            return Err(rpf_err(
                "rpf9.header.parameter_bounds",
                "parameter column span disagrees with directory bounds",
            ));
        }
    }
    Ok((anchor, fixed_count, width))
}

fn parameter_minimum(header: &RpfHeader, parameters: &[RpfTable]) -> Result<u64> {
    if parameters.is_empty() {
        return Ok(0);
    }
    let mut record_end = 0u64;
    for table in parameters {
        if table.record_size >> 16 != 1 || table.record_size & 0xFFFF == 0 {
            return Err(rpf_err(
                "rpf9.header.parameter_bounds",
                "unsupported parameter column descriptor",
            ));
        }
        let end = table.offset as u64
            + table.count as u64 * (table.record_size & 0xFFFF) as u64;
        record_end = record_end.max(end);
    }
    let width = header.field_2c & 0xFF;
    let indices = header.field_24 as u64 * parameters.len() as u64 * width as u64;
    Ok(align8(indices) + record_end)
}

fn parse_directory(
    header: &RpfHeader,
    plain: &[u8],
    payload_end: u64,
    descriptor_start: u64,
    encrypted: bool,
) -> Result<(Vec<RpfTable>, Vec<RpfEntry>)> {
    let (anchor, fixed_count, width) = directory_shape(header, encrypted)?;
    if descriptor_start != anchor {
        return Err(rpf_err(
            "rpf9.bootstrap.record_bounds",
            "encrypted descriptor location disagrees with header",
        ));
    }
    let table_count = header.field_20 as usize;
    let row_count = header.field_24 as u64;
    let fixed_count_usize = fixed_count as usize;
    let descriptor_end = descriptor_start
        .checked_add(table_count as u64 * 24)
        .ok_or_else(|| rpf_err("rpf9.directory.bounds", "directory descriptor overflow"))?;
    let mapping_end = descriptor_end
        .checked_add(row_count * fixed_count as u64 * width as u64)
        .ok_or_else(|| rpf_err("rpf9.directory.bounds", "directory index overflow"))?;
    let data_base = align8(mapping_end);
    if data_base > plain.len() as u64 {
        return Err(rpf_err(
            "rpf9.directory.bounds",
            "directory descriptor/index tables exceed directory bounds",
        ));
    }
    let mut tables = Vec::with_capacity(table_count);
    for index in 0..table_count {
        let at = usize::try_from(descriptor_start + index as u64 * 24)
            .map_err(|_| rpf_err("rpf9.directory.bounds", "descriptor offset overflow"))?;
        let identifier = u64_at(plain, at)
            .ok_or_else(|| rpf_err("rpf9.directory.bounds", "directory descriptor truncated"))?;
        let count = u32_at(plain, at + 8)
            .ok_or_else(|| rpf_err("rpf9.directory.bounds", "directory descriptor truncated"))?;
        let offset = u32_at(plain, at + 12)
            .ok_or_else(|| rpf_err("rpf9.directory.bounds", "directory descriptor truncated"))?;
        let record_size = u32_at(plain, at + 16)
            .ok_or_else(|| rpf_err("rpf9.directory.bounds", "directory descriptor truncated"))?;
        let field_14 = u32_at(plain, at + 20)
            .ok_or_else(|| rpf_err("rpf9.directory.bounds", "directory descriptor truncated"))?;
        tables.push(RpfTable {
            identifier,
            count,
            offset,
            record_size,
            field_14,
        });
    }
    let unique_identifiers: HashSet<u64> = tables.iter().map(|table| table.identifier).collect();
    if unique_identifiers.len() != tables.len() {
        return Err(rpf_err(
            "rpf9.directory.tables",
            "duplicate directory table identifier",
        ));
    }
    let fixed_tables = &tables[..fixed_count_usize];
    let identifiers: Vec<u64> = fixed_tables.iter().map(|table| table.identifier).collect();
    if header.field_22 != 0 {
        let minimum = parameter_minimum(header, &tables[fixed_count_usize..])?;
        let tail_bounds = header
            .index_size
            .checked_sub(header.field_08)
            .ok_or_else(|| {
                rpf_err(
                    "rpf9.directory.parameters",
                    "parameter index/record extents exceed opaque tail bounds",
                )
            })? as u64;
        if minimum > tail_bounds {
            return Err(rpf_err(
                "rpf9.directory.parameters",
                "parameter index/record extents exceed opaque tail bounds",
            ));
        }
    }
    for table in fixed_tables {
        if table.record_size >> 16 != 0 {
            return Err(rpf_err(
                "rpf9.directory.tables",
                "parameter column appears among fixed record columns",
            ));
        }
        if table.record_size < 1 {
            return Err(rpf_err(
                "rpf9.directory.tables",
                "directory table record size must be positive",
            ));
        }
        let record_end = table.offset as u64
            + table.count as u64 * table.record_size as u64;
        let available = plain.len() as u64 - data_base;
        if record_end > available {
            return Err(rpf_err(
                "rpf9.directory.bounds",
                "directory record table exceeds directory bounds",
            ));
        }
    }
    if !identifiers.contains(&FILE_TABLE) && !identifiers.contains(&COMPACT_FILE_TABLE) {
        return Err(rpf_err(
            "rpf9.directory.tables",
            "required file directory table is missing",
        ));
    }
    for (identifier, minimum) in [
        (FILE_TABLE, 24u32),
        (COMPACT_FILE_TABLE, 20u32),
        (HASH64_TABLE, 8u32),
        (HASH32_TABLE, 4u32),
    ] {
        match identifiers.iter().position(|value| *value == identifier) {
            None => {
                if identifier == HASH64_TABLE {
                    return Err(rpf_err(
                        "rpf9.directory.tables",
                        "required identity directory table is missing",
                    ));
                }
            }
            Some(index) => {
                if fixed_tables[index].record_size < minimum {
                    return Err(rpf_err(
                        "rpf9.directory.tables",
                        "directory table record size is too small",
                    ));
                }
            }
        }
    }

    let mut entries = Vec::with_capacity(usize::try_from(row_count).unwrap_or(0));
    for index in 0..row_count {
        let mapping_at = descriptor_end + index * fixed_count as u64 * width as u64;
        let missing = (1u64 << (8 * width)) - 1;
        let mut selected_indices: Vec<Option<u32>> = Vec::with_capacity(fixed_count_usize);
        for table_index in 0..fixed_count_usize {
            let at = usize::try_from(mapping_at + table_index as u64 * width as u64)
                .map_err(|_| rpf_err("rpf9.directory.bounds", "row mapping offset overflow"))?;
            let raw_value = match width {
                1 => *plain.get(at).ok_or_else(|| {
                    rpf_err("rpf9.directory.bounds", "row mapping exceeds directory bounds")
                })? as u64,
                2 => u16_at(plain, at).ok_or_else(|| {
                    rpf_err("rpf9.directory.bounds", "row mapping exceeds directory bounds")
                })? as u64,
                4 => u32_at(plain, at).ok_or_else(|| {
                    rpf_err("rpf9.directory.bounds", "row mapping exceeds directory bounds")
                })? as u64,
                _ => unreachable!(),
            };
            selected_indices.push(if raw_value == missing {
                None
            } else {
                Some(raw_value as u32)
            });
        }
        for (table, record_index) in fixed_tables.iter().zip(selected_indices.iter()) {
            if let Some(record_index) = record_index {
                if *record_index >= table.count {
                    return Err(rpf_err(
                        "rpf9.directory.rows",
                        format!("entry {index} references a nonexistent table record"),
                    ));
                }
            }
        }

        let record = |identifier: u64, stride: usize| -> Result<Option<(u64, &[u8])>> {
            let Some(table_index) = identifiers.iter().position(|value| *value == identifier)
            else {
                return Ok(None);
            };
            let table = &fixed_tables[table_index];
            let Some(selected) = selected_indices[table_index] else {
                return Ok(None);
            };
            let position = data_base
                .checked_add(table.offset as u64)
                .and_then(|v| v.checked_add(selected as u64 * table.record_size as u64))
                .ok_or_else(|| rpf_err("rpf9.directory.bounds", "directory record offset overflow"))?;
            let start = usize::try_from(position)
                .map_err(|_| rpf_err("rpf9.directory.bounds", "directory record offset overflow"))?;
            let slice = plain
                .get(start..start.saturating_add(stride))
                .ok_or_else(|| rpf_err("rpf9.directory.bounds", "directory record exceeds bounds"))?;
            Ok(Some((position, slice)))
        };

        let file_at = record(FILE_TABLE, 24)?;
        let compact_at = record(COMPACT_FILE_TABLE, 20)?;
        if file_at.is_some() == compact_at.is_some() {
            return Err(rpf_err(
                "rpf9.directory.rows",
                format!("entry {index} lacks a unique file record"),
            ));
        }
        let (
            offset,
            stored,
            size,
            kind_type,
            kind,
            record_layout,
            size_hint,
            system_size,
            raw_file_words,
        );
        if let Some((_, raw)) = file_at {
            let w0 = u64_at(raw, 0).unwrap();
            let w1 = u64_at(raw, 8).unwrap();
            let w2 = u64_at(raw, 16).unwrap();
            offset = (w0 & ((1u64 << 40) - 1)) * 16;
            stored = (w1 & ((1u64 << 40) - 1)) * 16;
            size = w2 & ((1u64 << 44) - 1);
            kind_type = ((w0 >> 40) & 0xFF) as u8;
            kind = if kind_type == 0 { "archive" } else { "file" }.to_string();
            record_layout = "file24".to_string();
            size_hint = None;
            system_size = None;
            raw_file_words = vec![w0, w1, w2];
        } else {
            let (_, raw) = compact_at.unwrap();
            let words: Vec<u32> = (0..5).map(|i| u32_at(raw, i * 4).unwrap()).collect();
            offset = words[3] as u64 * 16;
            stored = words[2] as u64 * 16;
            kind_type = (words[4] & 0xFF) as u8;
            kind = if kind_type == 0 { "archive" } else { "resource" }.to_string();
            system_size = Some((words[0] & 0xFFFF_FFF0) as u64);
            let decoded_size = (words[0] & 0xFFFF_FFF0) as u64
                + (words[1] & 0xFFFF_FFF0) as u64;
            if decoded_size > 0xFFFF_FFFF {
                return Err(rpf_err(
                    "rpf9.directory.rows",
                    format!("entry {index} compact resource decoded size overflows 32 bits"),
                ));
            }
            size = decoded_size;
            size_hint = Some(words[0]);
            record_layout = "resource20".to_string();
            raw_file_words = words.into_iter().map(|value| value as u64).collect();
        }
        if offset < header.index_size as u64 || offset > payload_end {
            return Err(rpf_err(
                "rpf9.directory.bounds",
                format!("entry {index} payload offset falls outside archive body"),
            ));
        }
        if stored > payload_end - offset {
            return Err(rpf_err(
                "rpf9.directory.bounds",
                format!("entry {index} stored payload exceeds archive body bounds"),
            ));
        }
        let hash64 = record(HASH64_TABLE, 8)?
            .map(|(_, raw)| format!("{:016x}", u64_at(raw, 0).unwrap()));
        let hash32 = record(HASH32_TABLE, 4)?
            .map(|(_, raw)| format!("{:08x}", u32_at(raw, 0).unwrap()));
        let mut table_indices = selected_indices;
        table_indices.extend(std::iter::repeat_n(None, header.field_22 as usize));
        entries.push(RpfEntry {
            index: index as usize,
            kind,
            offset,
            stored_size: stored,
            size: Some(size),
            kind_type,
            hash64,
            hash32,
            table_indices,
            raw_file_words,
            record_layout,
            size_hint,
            system_size,
        });
    }
    let mut ordered: Vec<&RpfEntry> = entries.iter().collect();
    ordered.sort_by_key(|entry| entry.offset);
    for pair in ordered.windows(2) {
        let previous = pair[0];
        let current = pair[1];
        let end = previous
            .offset
            .checked_add(previous.stored_size)
            .ok_or_else(|| rpf_err("rpf9.directory.bounds", "entry payload end overflow"))?;
        if end > current.offset {
            return Err(rpf_err(
                "rpf9.directory.bounds",
                "entry stored payload spans overlap",
            ));
        }
    }
    Ok((tables, entries))
}

// ---------------------------------------------------------------------------
// Runtime cipher material and CBC decryption
// ---------------------------------------------------------------------------

fn check_permutations(data: &[u8], label: &str) -> Result<()> {
    if data.len() < 16 * 256 {
        return Err(rpf_err(
            "rpf9.crypto",
            format!("{label}: S-box tables are truncated"),
        ));
    }
    for index in 0..16 {
        let page = &data[index * 256..(index + 1) * 256];
        let mut seen = [false; 256];
        for byte in page {
            seen[*byte as usize] = true;
        }
        if seen.iter().any(|value| !value) {
            return Err(rpf_err(
                "rpf9.crypto",
                format!("{label}: S-box {index} is not a byte permutation"),
            ));
        }
    }
    Ok(())
}

struct CipherMaterial {
    input: Vec<u8>,
    tables: Vec<u32>,
    keys: Vec<u8>,
}

struct KeySchedule<'a> {
    input: &'a [u8],
    tables: &'a [u32],
    round_keys: [u32; 60],
    output: &'a [u8],
}

impl CipherMaterial {
    fn new(tables: &[u8], keys: &[u8]) -> Result<Self> {
        if tables.len() != TABLE_BYTES {
            return Err(rpf_err(
                "rpf9.crypto",
                format!("cipher tables must contain exactly {TABLE_BYTES} bytes"),
            ));
        }
        if keys.is_empty() || keys.len() % 0x10F4 != 0 {
            return Err(rpf_err(
                "rpf9.crypto",
                "key material must be a nonempty multiple of 0x10F4 bytes",
            ));
        }
        check_permutations(&tables[..0x1000], "input tables")?;
        let mut table_words = Vec::with_capacity(16 * 256);
        for index in 0..16 {
            for word in 0..256 {
                table_words.push(
                    u32_at(tables, 0x1000 + index * 0x400 + word * 4).unwrap(),
                );
            }
        }
        let key_count = keys.len() / 0x10F4;
        for index in 0..key_count {
            let at = index * 0x10F4;
            check_permutations(
                &keys[at + 0xF4..at + 0x10F4],
                &format!("key {index} output tables"),
            )?;
        }
        Ok(CipherMaterial {
            input: tables[..0x1000].to_vec(),
            tables: table_words,
            keys: keys.to_vec(),
        })
    }

    fn key_count(&self) -> usize {
        self.keys.len() / 0x10F4
    }

    fn schedule(&self, index: usize) -> Result<KeySchedule<'_>> {
        if index >= self.key_count() {
            return Err(rpf_err(
                "rpf9.crypto",
                format!("key index outside 0..{}", self.key_count().saturating_sub(1)),
            ));
        }
        let at = index * 0x10F4;
        let mut round_keys = [0u32; 60];
        for (word_index, value) in round_keys.iter_mut().enumerate() {
            *value = u32_at(&self.keys, at + 4 + word_index * 4).unwrap();
        }
        Ok(KeySchedule {
            input: &self.input,
            tables: &self.tables,
            round_keys,
            output: &self.keys[at + 0xF4..at + 0x10F4],
        })
    }
}

impl KeySchedule<'_> {
    fn decrypt_block(&self, block: &[u8]) -> Result<[u8; 16]> {
        if block.len() != 16 {
            return Err(rpf_err(
                "rpf9.crypto",
                "cipher block must contain exactly 16 bytes",
            ));
        }
        let mut substituted = [0u8; 16];
        for (index, value) in block.iter().enumerate() {
            substituted[index] = self.input[index * 256 + *value as usize];
        }
        let mut state = [0u32; 4];
        for (index, word) in state.iter_mut().enumerate() {
            let raw = &substituted[index * 4..index * 4 + 4];
            let big = u32::from_be_bytes([raw[0], raw[1], raw[2], raw[3]]);
            *word = big ^ self.round_keys[index];
        }
        for round in 0..13 {
            let mut out = [0u32; 4];
            for word in 0..4 {
                let mut value = self.round_keys[4 + round * 4 + word];
                for (table, source, shift) in ROUND_TAPS[word] {
                    let byte = ((state[source] >> shift) & 0xFF) as usize;
                    value ^= self.tables[table * 256 + byte];
                }
                out[word] = value;
            }
            state = out;
        }
        let mut output = [0u8; 16];
        for i in 0..16 {
            let word_index = (((i / 4) as i32) - ((i % 4) as i32)).rem_euclid(4) as usize;
            let byte = ((state[word_index] >> (24 - 8 * (i % 4))) & 0xFF) as usize;
            output[i] = self.output[i * 256 + byte];
        }
        Ok(output)
    }

    fn decrypt_cbc(&self, ciphertext: &[u8], iv: &[u8; 16]) -> Result<Vec<u8>> {
        if ciphertext.len() % 16 != 0 {
            return Err(rpf_err(
                "rpf9.crypto",
                "CBC ciphertext length must be a multiple of 16",
            ));
        }
        let mut previous = *iv;
        let mut plain = Vec::with_capacity(ciphertext.len());
        for chunk in ciphertext.chunks_exact(16) {
            let decoded = self.decrypt_block(chunk)?;
            for index in 0..16 {
                plain.push(decoded[index] ^ previous[index]);
            }
            previous.copy_from_slice(chunk);
        }
        Ok(plain)
    }
}

struct ExecutableSection {
    offset: u64,
    size: u64,
}

fn initialized_data_sections(
    file: &mut File,
    file_size: u64,
) -> Result<Vec<ExecutableSection>> {
    let dos = read_exact_at(file, 0, 64, "PE DOS header")
        .map_err(|_| rpf_err("rpf9.crypto", "cipher provider requires a compatible PE executable"))?;
    if &dos[..2] != b"MZ" {
        return Err(rpf_err(
            "rpf9.crypto",
            "cipher provider requires a compatible PE executable",
        ));
    }
    let pe_at = u32_at(&dos, 60).unwrap() as u64;
    if file_size < 24 || pe_at > file_size - 24 {
        return Err(rpf_err(
            "rpf9.crypto",
            "PE header lies outside executable",
        ));
    }
    let coff = read_exact_at(file, pe_at, 24, "PE COFF header")?;
    if &coff[..4] != b"PE\0\0" {
        return Err(rpf_err("rpf9.crypto", "invalid PE signature"));
    }
    let machine = u16_at(&coff, 4).unwrap();
    let count = u16_at(&coff, 6).unwrap() as u64;
    let optional_size = u16_at(&coff, 20).unwrap() as u64;
    if machine != 0x8664 || !(1..=96).contains(&count) {
        return Err(rpf_err(
            "rpf9.crypto",
            "unsupported PE machine or section count",
        ));
    }
    let section_at = pe_at + 24 + optional_size;
    if section_at
        .checked_add(count * 40)
        .map_or(true, |end| end > file_size)
    {
        return Err(rpf_err(
            "rpf9.crypto",
            "PE section table lies outside executable",
        ));
    }
    let headers = read_exact_at(file, section_at, count * 40, "PE section headers")?;
    let mut sections = Vec::new();
    for index in 0..count as usize {
        let section = &headers[index * 40..(index + 1) * 40];
        let name = &section[..8];
        let name_end = name.iter().position(|byte| *byte == 0).unwrap_or(8);
        let name = &name[..name_end];
        if name != b".rdata" && name != b".data" {
            continue;
        }
        let size = u32_at(section, 16).unwrap() as u64;
        let offset = u32_at(section, 20).unwrap() as u64;
        let flags = u32_at(section, 36).unwrap();
        if flags & 0x2000_0000 != 0 || flags & 0x40 == 0 || size > 64 * 1024 * 1024 {
            return Err(rpf_err(
                "rpf9.crypto",
                "unsupported initialized data section",
            ));
        }
        if offset > file_size || size > file_size - offset {
            return Err(rpf_err(
                "rpf9.crypto",
                "initialized data section lies outside executable",
            ));
        }
        sections.push(ExecutableSection { offset, size });
    }
    if sections.is_empty() {
        return Err(rpf_err(
            "rpf9.crypto",
            "PE executable has no supported initialized data sections",
        ));
    }
    Ok(sections)
}

fn read_key_blobs(file: &mut File) -> Result<Vec<u8>> {
    let mut blobs = Vec::with_capacity(KEY_COUNT * 0x10F4);
    for index in 0..KEY_COUNT {
        let offset = KEY_FILE_OFFSET
            + index as u64 * KEY_STRIDE
            + if index == 0 { 0 } else { 32 };
        let blob = read_exact_at(file, offset, 0x10F4, "public key table").map_err(|_| {
            rpf_err(
                "rpf9.crypto",
                "executable is truncated at the public key-table location",
            )
        })?;
        check_permutations(&blob[0xF4..], &format!("key {index} output tables"))?;
        blobs.extend_from_slice(&blob);
    }
    Ok(blobs)
}

fn find_iv_matches(file: &mut File, section: &ExecutableSection) -> Result<Vec<[u8; 16]>> {
    let data = read_exact_at(file, section.offset, section.size, "initialized data section")?;
    let mut found = Vec::new();
    if data.len() >= 16 {
        for offset in 0..=data.len() - 16 {
            let window = &data[offset..offset + 16];
            let digest = sha256_hex(window);
            if IV_FINGERPRINTS.contains(&digest.as_str()) {
                let mut iv = [0u8; 16];
                iv.copy_from_slice(window);
                found.push(iv);
            }
        }
    }
    Ok(found)
}

struct CipherMaterialIv {
    material: CipherMaterial,
    iv: [u8; 16],
}

type MaterialKey = (PathBuf, u64, u64, Option<u64>);

fn material_cache() -> &'static Mutex<HashMap<MaterialKey, Arc<CipherMaterialIv>>> {
    static CACHE: OnceLock<Mutex<HashMap<MaterialKey, Arc<CipherMaterialIv>>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn nanos_since_epoch(time: std::time::SystemTime) -> u64 {
    time.duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_nanos() as u64)
        .unwrap_or(0)
}

fn load_cipher_material(executable: &Path) -> Result<Arc<CipherMaterialIv>> {
    let resolved = executable
        .canonicalize()
        .unwrap_or_else(|_| executable.to_path_buf());
    let metadata = fs::metadata(&resolved).with_context(|| {
        format!(
            "rpf9.crypto: cannot stat cipher executable {}",
            resolved.display()
        )
    })?;
    if !metadata.is_file() {
        return Err(rpf_err(
            "rpf9.crypto",
            "cipher executable source must be a regular file",
        ));
    }
    let identity: MaterialKey = (
        resolved.clone(),
        metadata.len(),
        metadata.modified().map(nanos_since_epoch).unwrap_or(0),
        metadata.created().ok().map(nanos_since_epoch),
    );
    if let Some(cached) = material_cache()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .get(&identity)
        .cloned()
    {
        return Ok(cached);
    }
    let file_size = metadata.len();
    let mut file = File::open(&resolved).with_context(|| {
        format!(
            "rpf9.crypto: cannot open cipher executable {}",
            resolved.display()
        )
    })?;
    let sections = initialized_data_sections(&mut file, file_size)?;
    if !sections.iter().any(|section| {
        section.offset <= TABLE_FILE_OFFSET
            && TABLE_FILE_OFFSET + TABLE_BYTES as u64 <= section.offset + section.size
    }) {
        return Err(rpf_err(
            "rpf9.crypto",
            "compatible cipher tables are outside initialized data",
        ));
    }
    let tables = read_exact_at(&mut file, TABLE_FILE_OFFSET, TABLE_BYTES as u64, "cipher tables")
        .map_err(|_| rpf_err("rpf9.crypto", "executable is truncated at the cipher-table location"))?;
    if sha256_hex(&tables) != TABLE_FINGERPRINT {
        return Err(rpf_err(
            "rpf9.crypto",
            "executable does not match the supported cipher-table profile",
        ));
    }
    let keys = read_key_blobs(&mut file)?;
    let mut matches = Vec::new();
    for section in &sections {
        matches.extend(find_iv_matches(&mut file, section)?);
    }
    if matches.len() != 1 {
        return Err(rpf_err(
            "rpf9.crypto",
            format!(
                "executable has {} matching cipher IV locations; expected one",
                matches.len()
            ),
        ));
    }
    let material = Arc::new(CipherMaterialIv {
        material: CipherMaterial::new(&tables, &keys)?,
        iv: matches[0],
    });
    material_cache()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .insert(identity, material.clone());
    Ok(material)
}

fn decrypt_directory(
    header: &RpfHeader,
    ciphertext: &[u8],
    executable: &Path,
    payload_end: u64,
) -> Result<(Vec<RpfTable>, Vec<RpfEntry>, usize)> {
    let loaded = load_cipher_material(executable)?;
    let meaningful = header
        .field_08
        .checked_sub(HEADER_SIZE as u32)
        .ok_or_else(|| rpf_err("rpf9.crypto", "encrypted directory boundary is too small"))?
        as usize;
    if ciphertext.len() % 16 != 0 || meaningful % 16 != 0 || ciphertext.len() < meaningful {
        return Err(rpf_err(
            "rpf9.crypto",
            "encrypted directory spans must contain whole cipher blocks",
        ));
    }
    let anchor = directory_shape(header, true)?.0;
    let mut accepted: Vec<(Vec<RpfTable>, Vec<RpfEntry>, usize)> = Vec::new();
    let mut marker_candidates = 0usize;
    let mut structural_failures = 0usize;
    for index in 0..loaded.material.key_count() {
        let schedule = loaded.material.schedule(index)?;
        let candidate = schedule.decrypt_cbc(&ciphertext[..meaningful], &loaded.iv)?;
        let descriptors_start = anchor as usize;
        let descriptors_end = descriptors_start
            .checked_add(header.field_20 as usize * 24)
            .ok_or_else(|| rpf_err("rpf9.directory.bounds", "descriptor bounds overflow"))?;
        let Some(descriptors) = candidate.get(descriptors_start..descriptors_end) else {
            continue;
        };
        let mut identifiers = HashSet::new();
        for at in (0..descriptors.len()).step_by(24) {
            identifiers.insert(u64_at(descriptors, at).unwrap());
        }
        if !identifiers.contains(&HASH64_TABLE)
            || (!identifiers.contains(&FILE_TABLE)
                && !identifiers.contains(&COMPACT_FILE_TABLE))
        {
            continue;
        }
        marker_candidates += 1;
        match parse_directory(header, &candidate, payload_end, anchor, true) {
            Ok((tables, entries)) => {
                accepted.push((tables, entries, index));
                if accepted.len() > 1 {
                    return Err(rpf_err(
                        "rpf9.directory_key.ambiguous",
                        "multiple keys produce valid directories; refusing ambiguity",
                    ));
                }
            }
            Err(_) => structural_failures += 1,
        }
    }
    if accepted.is_empty() {
        return Err(anyhow!(
            "rpf9.directory_key.unsupported: no key produced a complete supported RPF9 directory \
             (attempted_keys={}, marker_candidates={}, structural_failures={})",
            loaded.material.key_count(),
            marker_candidates,
            structural_failures
        ));
    }
    Ok(accepted.remove(0))
}

// ---------------------------------------------------------------------------
// Public directory / member API
// ---------------------------------------------------------------------------

pub fn read_directory(path: &Path, executable: Option<&Path>) -> Result<RpfDirectory> {
    read_directory_range(
        path,
        executable,
        0,
        None,
        &RpfLimits::default(),
    )
}

pub fn read_directory_range(
    path: &Path,
    executable: Option<&Path>,
    start: u64,
    length: Option<u64>,
    limits: &RpfLimits,
) -> Result<RpfDirectory> {
    if limits.max_entries == 0 || limits.max_entries > DEFAULT_MAX_ENTRIES {
        return Err(rpf_err("rpf9.budget", "max_entries must be positive"));
    }
    let (start, length) = archive_span(path, start, length)?;
    let mut file = File::open(path)
        .with_context(|| format!("rpf9.span: cannot open archive {}", path.display()))?;
    let header_raw = read_exact_at(&mut file, start, HEADER_SIZE, "RPF9 header")?;
    let header = parse_header(&header_raw)?;
    if header.field_24 as u64 > limits.max_entries {
        return Err(rpf_err(
            "rpf9.budget.entries",
            "directory entry count exceeds max_entries",
        ));
    }
    if (header.index_size as u64) < HEADER_SIZE || header.index_size as u64 > length {
        return Err(rpf_err(
            "rpf9.header.bounds",
            "directory boundary falls outside archive span",
        ));
    }
    if (header.field_08 as u64) < HEADER_SIZE || header.field_08 > header.index_size {
        return Err(rpf_err(
            "rpf9.header.bounds",
            "declared directory boundary falls outside stored index",
        ));
    }
    let payload_end = length
        .checked_sub(header.field_0c as u64)
        .ok_or_else(|| {
            rpf_err(
                "rpf9.header.bounds",
                "declared trailer overlaps directory or exceeds archive span",
            )
        })?;
    if payload_end < header.index_size as u64 {
        return Err(rpf_err(
            "rpf9.header.bounds",
            "declared trailer overlaps directory or exceeds archive span",
        ));
    }
    if header.index_size as u64 > limits.max_directory_bytes {
        return Err(rpf_err(
            "rpf9.budget.directory_bytes",
            "directory exceeds max_directory_bytes",
        ));
    }
    let mode = (header.field_2c >> 16) & 0xFF;
    if !matches!(mode, 0 | 2 | 8 | 9) {
        return Err(rpf_err(
            "rpf9.header.mode_unsupported",
            "unsupported directory mode in field_2c",
        ));
    }
    let encrypted = mode == 9;
    if encrypted && executable.is_none() {
        return Err(rpf_err(
            "rpf9.crypto.executable_required",
            "encrypted directory requires the matching title executable",
        ));
    }
    let (anchor, fixed_count, width) = directory_shape(&header, encrypted)?;
    let minimum_directory = align8(
        anchor
            + header.field_20 as u64 * 24
            + header.field_24 as u64 * fixed_count as u64 * width as u64,
    );
    if minimum_directory > (header.field_08 as u64 - HEADER_SIZE) {
        return Err(rpf_err(
            "rpf9.header.bounds",
            "directory descriptor/index tables exceed directory bounds",
        ));
    }
    if encrypted
        && ((header.index_size as u64 - HEADER_SIZE) % 16 != 0
            || (header.field_08 as u64 - HEADER_SIZE) % 16 != 0)
    {
        return Err(rpf_err(
            "rpf9.header.bounds",
            "encrypted directory spans must contain whole cipher blocks",
        ));
    }
    let end = if encrypted || header.field_22 != 0 {
        header.index_size as u64
    } else {
        header.field_08 as u64
    };
    let directory = read_exact_at(&mut file, start + HEADER_SIZE, end - HEADER_SIZE, "RPF9 directory")?;
    let (tables, entries, key_index) = if encrypted {
        let (tables, entries, key_index) = decrypt_directory(
            &header,
            &directory,
            executable.unwrap(),
            payload_end,
        )?;
        (tables, entries, Some(key_index))
    } else {
        let (tables, entries) = parse_directory(
            &header,
            &directory[..header.field_08 as usize - HEADER_SIZE as usize],
            payload_end,
            0,
            false,
        )?;
        (tables, entries, None)
    };
    Ok(RpfDirectory {
        path: path.to_path_buf(),
        start,
        length,
        header,
        tables,
        entries,
        encrypted,
        directory_key_index: key_index,
    })
}

struct DirectoryView<'a> {
    plain: &'a [u8],
    base: u64,
    fixed_tables: &'a [RpfTable],
}

impl<'a> DirectoryView<'a> {
    fn new(
        header: &RpfHeader,
        plain: &'a [u8],
        anchor: u64,
        plain_offset: u64,
        tables: &'a [RpfTable],
    ) -> Result<Self> {
        let encrypted = (header.field_2c >> 16) & 0xFF == 9;
        let (_, fixed, width) = directory_shape(header, encrypted)?;
        let base = align8(
            anchor
                + header.field_20 as u64 * 24
                + header.field_24 as u64 * fixed as u64 * width as u64,
        );
        let fixed_tables = tables
            .get(..fixed as usize)
            .ok_or_else(|| rpf_err("rpf9.directory.tables", "fixed table slice missing"))?;
        // plain_offset is retained for parity with range-decrypt views; the
        // builder only uses full views starting at directory offset zero.
        let _ = plain_offset;
        Ok(DirectoryView {
            plain,
            base,
            fixed_tables,
        })
    }

    fn record(
        &self,
        entry: &RpfEntry,
        identifier: u64,
        stride: u64,
    ) -> Result<Option<(u64, Vec<u8>)>> {
        for (index, table) in self.fixed_tables.iter().enumerate() {
            if table.identifier != identifier {
                continue;
            }
            let Some(selected) = entry.table_indices.get(index).copied().flatten() else {
                continue;
            };
            if table.record_size as u64 != stride {
                return Err(rpf_err(
                    "rpf9.payload.metadata_unsupported",
                    "unsupported member metadata record size",
                ));
            }
            let position = self
                .base
                .checked_add(table.offset as u64)
                .and_then(|value| value.checked_add(selected as u64 * stride))
                .ok_or_else(|| {
                    rpf_err("rpf9.payload.metadata_bounds", "member metadata offset overflow")
                })?;
            let start = usize::try_from(position).map_err(|_| {
                rpf_err("rpf9.payload.metadata_bounds", "member metadata offset overflow")
            })?;
            let stride_usize = stride as usize;
            let raw = self
                .plain
                .get(start..start.saturating_add(stride_usize))
                .ok_or_else(|| {
                    rpf_err(
                        "rpf9.payload.metadata_bounds",
                        "member metadata record exceeds fixed directory",
                    )
                })?;
            return Ok(Some((position, raw.to_vec())));
        }
        Ok(None)
    }
}

#[derive(Debug, Clone, Copy)]
struct Chunk {
    offset: u64,
    read_size: u64,
    size: u64,
    codec: u8,
}

fn inflate_exact(
    encoded: &[u8],
    expected_size: u64,
    zlib_header: bool,
    allow_trailing: bool,
) -> Result<Vec<u8>> {
    let expected_usize = usize::try_from(expected_size).map_err(|_| {
        rpf_err("rpf9.payload.compression_invalid", "expected output size is too large")
    })?;
    let mut decoder = Decompress::new(zlib_header);
    let mut out = Vec::with_capacity(expected_usize.saturating_add(1).min(16 * 1024 * 1024));
    let mut buffer = vec![0u8; 32 * 1024];
    let mut input_pos = 0usize;
    loop {
        let previous_in = decoder.total_in() as usize;
        let previous_out = decoder.total_out() as usize;
        let status = decoder
            .decompress(&encoded[input_pos..], &mut buffer, FlushDecompress::None)
            .map_err(|_| {
                rpf_err(
                    "rpf9.payload.compression_invalid",
                    "member compression stream is invalid or unsupported",
                )
            })?;
        let new_in = decoder.total_in() as usize;
        let new_out = decoder.total_out() as usize;
        let consumed = new_in.saturating_sub(previous_in);
        let produced = new_out.saturating_sub(previous_out);
        input_pos = input_pos.saturating_add(consumed);
        if produced > 0 {
            if (out.len() as u64).saturating_add(produced as u64) > expected_size {
                return Err(rpf_err(
                    "rpf9.payload.compression_invalid",
                    "member compression stream disagrees with its declared extent or size",
                ));
            }
            out.extend_from_slice(&buffer[..produced]);
        }
        if status == Status::StreamEnd {
            if out.len() as u64 != expected_size {
                return Err(rpf_err(
                    "rpf9.payload.compression_invalid",
                    "member compression stream disagrees with its declared extent or size",
                ));
            }
            if input_pos != encoded.len() && !allow_trailing {
                return Err(rpf_err(
                    "rpf9.payload.compression_invalid",
                    "member compression stream disagrees with its declared extent or size",
                ));
            }
            return Ok(out);
        }
        if consumed == 0 && produced == 0 {
            return Err(rpf_err(
                "rpf9.payload.compression_invalid",
                "member compression stream is invalid or unsupported",
            ));
        }
        if input_pos >= encoded.len() && produced == 0 {
            return Err(rpf_err(
                "rpf9.payload.compression_invalid",
                "member compression stream disagrees with its declared extent or size",
            ));
        }
    }
}

fn member_chunks(
    view: &DirectoryView<'_>,
    entry: &RpfEntry,
    descriptor: Option<(u64, Vec<u8>)>,
    max_chunks: u64,
) -> Result<(Option<Vec<Chunk>>, u64)> {
    let Some((position, raw)) = descriptor else {
        return Ok((None, 0));
    };
    let relative = u32_at(&raw, 0).unwrap() as u64;
    let packed = u32_at(&raw, 4).unwrap();
    let count = (packed & 0xFFFF) as u64;
    let profile = packed >> 24;
    if count == 0 || count > max_chunks {
        return Err(rpf_err(
            "rpf9.payload.chunk_budget",
            "member chunk count is empty or exceeds max_chunks",
        ));
    }
    if !matches!(profile, 2 | 3 | 4) {
        return Err(rpf_err(
            "rpf9.payload.metadata_unsupported",
            format!("unsupported member chunk array profile: {profile}"),
        ));
    }
    let numerator = position
        .checked_add(relative)
        .ok_or_else(|| rpf_err("rpf9.payload.metadata_bounds", "chunk array offset overflow"))?;
    let start = numerator; // plain_offset is zero for complete directory views.
    let bytes = count
        .checked_mul(8)
        .ok_or_else(|| rpf_err("rpf9.payload.metadata_bounds", "chunk array size overflow"))?;
    if start > view.plain.len() as u64 || bytes > view.plain.len() as u64 - start {
        return Err(rpf_err(
            "rpf9.payload.metadata_bounds",
            "member chunk array exceeds fixed directory",
        ));
    }
    if entry.record_layout != "file24" && entry.record_layout != "resource20" {
        return Err(rpf_err(
            "rpf9.payload.metadata_unsupported",
            "unsupported mapped member record layout",
        ));
    }
    let prefix = if entry.record_layout == "resource20" { 16u64 } else { 0u64 };
    let mut chunks = Vec::with_capacity(count as usize);
    let mut offset = prefix;
    for index in 0..count {
        let at = start as usize + index as usize * 8;
        let word = u64_at(view.plain, at).unwrap();
        let chunk = match profile {
            3 => {
                Chunk {
                    offset,
                    read_size: 65_536 - ((word >> 16) & 0xFFFF),
                    size: 65_536 - (word & 0xFFFF),
                    codec: ((word >> 60) & 3) as u8,
                }
            }
            2 => {
                let allocation = ((word >> 32) & 0x03FF_FFFF) * 16;
                let trim = (word >> 58) & 15;
                if trim > allocation {
                    return Err(rpf_err(
                        "rpf9.payload.chunk_bounds",
                        "member chunk trim exceeds allocation",
                    ));
                }
                Chunk {
                    offset,
                    read_size: allocation - trim,
                    size: (word & 0xFFFF_FFFF) * 16,
                    codec: (word >> 62) as u8,
                }
            }
            4 => {
                let size = word & 0x0FFF_FFFF;
                let allocation = ((word >> 28) & 0xFF_FFFF) * 16;
                let trim = (word >> 52) & 15;
                if size == 0 {
                    return Err(rpf_err(
                        "rpf9.payload.chunk_bounds",
                        "profile4 member chunk decoded size must be positive",
                    ));
                }
                if trim > allocation {
                    return Err(rpf_err(
                        "rpf9.payload.chunk_bounds",
                        "member chunk trim exceeds allocation",
                    ));
                }
                Chunk {
                    offset,
                    read_size: allocation - trim,
                    size,
                    codec: ((word >> 56) & 3) as u8,
                }
            }
            _ => unreachable!(),
        };
        let next = offset
            .checked_add(chunk.read_size)
            .ok_or_else(|| rpf_err("rpf9.payload.chunk_bounds", "member chunk offset overflow"))?;
        offset = align16(next);
        chunks.push(chunk);
    }
    Ok((Some(chunks), prefix))
}

fn decode_chunks(
    stored: &[u8],
    chunks: &[Chunk],
    expected_size: u64,
    prefix_size: u64,
) -> Result<Vec<u8>> {
    let mut previous_end = prefix_size;
    let mut total = 0u64;
    for (index, chunk) in chunks.iter().enumerate() {
        let minimum = if index == 0 {
            prefix_size
        } else {
            align16(previous_end)
        };
        let end = chunk
            .offset
            .checked_add(chunk.read_size)
            .ok_or_else(|| rpf_err("rpf9.payload.chunk_bounds", "chunk end overflow"))?;
        if chunk.offset < minimum
            || chunk.offset % 16 != 0
            || (index == 0 && chunk.offset != prefix_size)
            || end > stored.len() as u64
        {
            return Err(rpf_err(
                "rpf9.payload.chunk_bounds",
                "member chunk falls outside its stored allocation",
            ));
        }
        if chunk.codec != 0 && chunk.codec != 3 {
            return Err(rpf_err(
                "rpf9.payload.codec_unsupported",
                format!("unsupported member chunk codec: {}", chunk.codec),
            ));
        }
        if chunk.codec == 0 && chunk.read_size != chunk.size {
            return Err(rpf_err(
                "rpf9.payload.chunk_bounds",
                "raw member chunk has inconsistent sizes",
            ));
        }
        total = total
            .checked_add(chunk.size)
            .ok_or_else(|| rpf_err("rpf9.payload.output_budget", "member chunk total overflow"))?;
        if total > expected_size {
            return Err(rpf_err(
                "rpf9.payload.output_budget",
                "member chunks exceed declared output size",
            ));
        }
        previous_end = end;
    }
    if total != expected_size {
        return Err(rpf_err(
            "rpf9.payload.chunk_bounds",
            "member chunk sizes disagree with declared output size",
        ));
    }
    let capacity = usize::try_from(expected_size)
        .map_err(|_| rpf_err("rpf9.payload.output_budget", "declared member size too large"))?;
    let mut out = Vec::with_capacity(capacity);
    for chunk in chunks {
        let start = chunk.offset as usize;
        let end = (chunk.offset + chunk.read_size) as usize;
        let encoded = &stored[start..end];
        if chunk.codec == 0 {
            out.extend_from_slice(encoded);
        } else {
            let decoded = inflate_exact(encoded, chunk.size, true, false)?;
            out.extend_from_slice(&decoded);
        }
    }
    Ok(out)
}

fn selected_entry<'a>(
    directory: &'a RpfDirectory,
    index: usize,
    limits: &RpfLimits,
) -> Result<&'a RpfEntry> {
    let Some(entry) = directory.entries.get(index) else {
        return Err(rpf_err(
            "rpf9.payload.index_invalid",
            "member index exceeds directory entry count",
        ));
    };
    let size = entry.size.ok_or_else(|| {
        rpf_err("rpf9.payload.output_budget", "declared member size exceeds max_output_bytes")
    })?;
    if size > limits.max_output_bytes {
        return Err(rpf_err(
            "rpf9.payload.output_budget",
            "declared member size exceeds max_output_bytes",
        ));
    }
    if entry.stored_size > limits.max_stored_bytes {
        return Err(rpf_err(
            "rpf9.payload.stored_budget",
            "stored member allocation exceeds max_stored_bytes",
        ));
    }
    Ok(entry)
}

fn read_member_with_directory(
    directory: &RpfDirectory,
    index: usize,
    executable: Option<&Path>,
    limits: &RpfLimits,
) -> Result<Vec<u8>> {
    let entry = selected_entry(directory, index, limits)?;
    let mut file = File::open(&directory.path)
        .with_context(|| format!("rpf9.span: cannot open archive {}", directory.path.display()))?;
    let stored = read_exact_at(
        &mut file,
        directory.start + entry.offset,
        entry.stored_size,
        "stored member",
    )?;
    let header = &directory.header;
    let plain: Vec<u8>;
    let anchor: u64;
    if directory.encrypted {
        let executable = executable.ok_or_else(|| {
            rpf_err(
                "rpf9.crypto.executable_required",
                "encrypted directory requires the matching title executable",
            )
        })?;
        let loaded = load_cipher_material(executable)?;
        anchor = directory_shape(header, true)?.0;
        let end = header.index_size as u64;
        let ciphertext = read_exact_at(
            &mut file,
            directory.start + HEADER_SIZE,
            end - HEADER_SIZE,
            "RPF9 directory",
        )?;
        let key_index = directory.directory_key_index.ok_or_else(|| {
            rpf_err("rpf9.crypto", "encrypted directory has no accepted key index")
        })?;
        plain = loaded
            .material
            .schedule(key_index)?
            .decrypt_cbc(&ciphertext, &loaded.iv)?;
    } else {
        anchor = directory_shape(header, false)?.0;
        let end = if header.field_22 != 0 {
            header.field_08 as u64
        } else {
            header.field_08 as u64
        };
        let ciphertext = read_exact_at(
            &mut file,
            directory.start + HEADER_SIZE,
            end - HEADER_SIZE,
            "RPF9 directory",
        )?;
        let plain_len = header.field_08 as usize - HEADER_SIZE as usize;
        plain = ciphertext[..plain_len].to_vec();
    }
    let view = DirectoryView::new(header, &plain, anchor, 0, &directory.tables)?;
    let context = view.record(entry, CONTEXT_TABLE, 64)?;
    if context.is_some() {
        return Err(rpf_err(
            "rpf9.payload.crypto_context_unsupported",
            "member cipher context is not supported by this minimal port",
        ));
    }
    let descriptor = view.record(entry, CHUNK_TABLE, 8)?;
    let (chunks, prefix) = member_chunks(&view, entry, descriptor, limits.max_chunks)?;
    let size = entry.size.unwrap();
    let Some(chunks) = chunks else {
        if stored.len() as u64 >= size {
            return Ok(stored[..size as usize].to_vec());
        }
        return inflate_exact(&stored, size, false, true);
    };
    decode_chunks(&stored, &chunks, size, prefix)
}

pub fn read_member(
    path: &Path,
    index: usize,
    executable: Option<&Path>,
) -> Result<Vec<u8>> {
    read_member_range(
        path,
        index,
        executable,
        0,
        None,
        &RpfLimits::default(),
    )
}

pub fn read_member_range(
    path: &Path,
    index: usize,
    executable: Option<&Path>,
    start: u64,
    length: Option<u64>,
    limits: &RpfLimits,
) -> Result<Vec<u8>> {
    let directory = read_directory_range(path, executable, start, length, limits)?;
    read_member_with_directory(&directory, index, executable, limits)
}

fn write_atomic(target: &Path, data: &[u8]) -> Result<()> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let Some(file_name) = target.file_name() else {
        return Err(rpf_err(
            "rpf9.payload.output_invalid",
            "member output must name a file",
        ));
    };
    if file_name == "." || file_name == ".." {
        return Err(rpf_err(
            "rpf9.payload.output_invalid",
            "member output must name a file",
        ));
    }
    if target.is_dir() {
        return Err(rpf_err(
            "rpf9.payload.output_invalid",
            "member output must name a file",
        ));
    }
    let parent = target.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)
        .with_context(|| format!("cannot create output directory {}", parent.display()))?;
    let serial = COUNTER.fetch_add(1, Ordering::Relaxed);
    let temp_name = format!(
        ".{}.{}.{}.tmp",
        file_name.to_string_lossy(),
        std::process::id(),
        serial
    );
    let temp = parent.join(temp_name);
    {
        let mut file = File::create(&temp)
            .with_context(|| format!("cannot create temporary output {}", temp.display()))?;
        file.write_all(data)
            .with_context(|| format!("cannot write temporary output {}", temp.display()))?;
        file.sync_all().ok();
    }
    if let Err(error) = fs::rename(&temp, target) {
        // Windows does not replace an existing destination with rename.
        if target.exists() {
            let _ = fs::remove_file(target);
            if let Err(second) = fs::rename(&temp, target) {
                let _ = fs::remove_file(&temp);
                return Err(second).with_context(|| {
                    format!("cannot replace output {}", target.display())
                });
            }
        } else {
            let _ = fs::remove_file(&temp);
            return Err(error).with_context(|| {
                format!("cannot move temporary output into {}", target.display())
            });
        }
    }
    Ok(())
}

pub fn extract_member(
    path: &Path,
    index: usize,
    output: &Path,
    executable: Option<&Path>,
) -> Result<RpfMemberResult> {
    let Some(name) = output.file_name().and_then(|value| value.to_str()) else {
        return Err(rpf_err(
            "rpf9.payload.output_invalid",
            "member output must name a file",
        ));
    };
    if name.is_empty() || name == "." || name == ".." || output.is_dir() {
        return Err(rpf_err(
            "rpf9.payload.output_invalid",
            "member output must name a file",
        ));
    }
    for source in [Some(path), executable].into_iter().flatten() {
        if let (Ok(a), Ok(b)) = (output.canonicalize(), source.canonicalize()) {
            if a == b {
                return Err(rpf_err(
                    "rpf9.payload.output_invalid",
                    "member output aliases an input file",
                ));
            }
        }
    }
    let data = read_member(path, index, executable)?;
    write_atomic(output, &data)?;
    Ok(RpfMemberResult {
        output: output.to_path_buf(),
        entry_index: index,
        size: data.len() as u64,
        sha256: sha256_hex(&data),
    })
}

pub fn extract_stock_audio(
    audio_rpf: &Path,
    executable: &Path,
    output_dir: &Path,
) -> Result<RpfStockResult> {
    extract_stock_audio_entry(audio_rpf, executable, output_dir, 14)
}

pub fn extract_stock_audio_entry(
    audio_rpf: &Path,
    executable: &Path,
    output_dir: &Path,
    archive_entry: usize,
) -> Result<RpfStockResult> {
    let outer = read_directory(audio_rpf, Some(executable))?;
    let Some(nested_entry) = outer.entries.get(archive_entry) else {
        return Err(rpf_err(
            "rpf9.stock.entry",
            "audio-config archive entry is missing",
        ));
    };
    let nested_size = nested_entry.size.unwrap_or(u64::MAX);
    if nested_entry.kind != "archive" || nested_size != nested_entry.stored_size {
        return Err(rpf_err(
            "rpf9.stock.entry",
            "audio-config entry is not a stored nested archive",
        ));
    }
    let nested_start = outer
        .start
        .checked_add(nested_entry.offset)
        .ok_or_else(|| rpf_err("rpf9.stock.entry", "nested archive offset overflow"))?;
    let nested_length = nested_entry.stored_size;
    let nested = read_directory_range(
        audio_rpf,
        Some(executable),
        nested_start,
        Some(nested_length),
        &RpfLimits::default(),
    )?;
    fs::create_dir_all(output_dir)
        .with_context(|| format!("cannot create stock output directory {}", output_dir.display()))?;
    let limits = RpfLimits::default();
    let mut results: HashMap<u32, RpfMemberResult> = HashMap::new();
    for (member_index, filename, expected_family) in [
        (6usize, "family86.bin", 86u32),
        (15usize, "family166.bin", 166u32),
    ] {
        let data = read_member_with_directory(&nested, member_index, Some(executable), &limits)
            .with_context(|| {
                format!("cannot extract stock family member {member_index} ({filename})")
            })?;
        if data.len() < 4 {
            return Err(rpf_err(
                "rpf9.stock.family",
                format!("family member {member_index} is truncated"),
            ));
        }
        let got = u32_at(&data, 0).unwrap();
        if got != expected_family {
            return Err(rpf_err(
                "rpf9.stock.family",
                format!(
                    "family member {member_index} starts with family {got}, expected {expected_family}"
                ),
            ));
        }
        let target = output_dir.join(filename);
        write_atomic(&target, &data)?;
        let result = RpfMemberResult {
            output: target,
            entry_index: member_index,
            size: data.len() as u64,
            sha256: sha256_hex(&data),
        };
        results.insert(expected_family, result);
    }
    let family86 = results.remove(&86).unwrap();
    let family166 = results.remove(&166).unwrap();
    Ok(RpfStockResult {
        audio_rpf: audio_rpf.to_path_buf(),
        nested_offset: nested_start,
        nested_size: nested_length,
        family86,
        family166,
    })
}

/// Extract the stock family-86/166 resources from `audio.rpf` root entry 14.
pub fn extract_stock_config(
    audio_rpf: &Path,
    title_exe: &Path,
    out_dir: &Path,
) -> Result<StockConfig> {
    let result = extract_stock_audio(audio_rpf, title_exe, out_dir)?;
    Ok(StockConfig {
        audio_rpf: result.audio_rpf,
        nested_offset: result.nested_offset,
        nested_size: result.nested_size,
        family86_path: result.family86.output,
        family166_path: result.family166.output,
        family86_sha256: result.family86.sha256,
        family166_sha256: result.family166.sha256,
        family86_size: result.family86.size,
        family166_size: result.family166.size,
    })
}

/// Resolve `audio.rpf` inside a game folder (exact name preferred, then a
/// case-insensitive directory scan).
pub fn resolve_audio_rpf(game_dir: &Path) -> Result<PathBuf> {
    let direct = game_dir.join("audio.rpf");
    if direct.is_file() {
        return Ok(direct);
    }
    if let Ok(entries) = fs::read_dir(game_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_file()
                && path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.eq_ignore_ascii_case("audio.rpf"))
            {
                return Ok(path);
            }
        }
    }
    bail!("audio.rpf not found in {}", game_dir.display())
}

/// Port of the builder heuristic: the largest `.exe` in the folder.
pub fn find_title_executable_in(folder: &Path) -> Option<PathBuf> {
    if !folder.is_dir() {
        return None;
    }
    let mut candidates = Vec::new();
    for entry in fs::read_dir(folder).ok()?.flatten() {
        let path = entry.path();
        let is_exe = path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"));
        if path.is_file() && is_exe {
            candidates.push(path);
        }
    }
    candidates.into_iter().max_by_key(|path| {
        fs::metadata(path).map(|meta| meta.len()).unwrap_or(0)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn synthetic_permutation_page(seed: u32) -> Vec<u8> {
        let mut page: Vec<u8> = (0..=255).collect();
        let mut state = seed;
        for i in (1..page.len()).rev() {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let j = (state as usize) % (i + 1);
            page.swap(i, j);
        }
        page
    }

    fn synthetic_material() -> (Vec<u8>, Vec<u8>) {
        let mut tables = vec![0u8; TABLE_BYTES];
        for page in 0..16 {
            let bytes = synthetic_permutation_page(100 + page as u32);
            tables[page * 256..(page + 1) * 256].copy_from_slice(&bytes);
        }
        for index in 0..16 {
            for word in 0..256u32 {
                let value = word
                    .wrapping_mul(0x9E37_79B9)
                    .wrapping_add(index as u32 * 0x0101_0101)
                    .rotate_left((word % 13) as u32);
                tables[0x1000 + index * 0x400 + word as usize * 4
                    ..0x1000 + index * 0x400 + word as usize * 4 + 4]
                    .copy_from_slice(&value.to_le_bytes());
            }
        }
        let mut keys = vec![0u8; 2 * 0x10F4];
        for key_index in 0..2 {
            let base = key_index * 0x10F4;
            for word in 0..60u32 {
                let value = word
                    .wrapping_mul(0x85EB_CA6B)
                    .wrapping_add(key_index as u32 * 0x1234_5678);
                keys[base + 4 + word as usize * 4..base + 4 + word as usize * 4 + 4]
                    .copy_from_slice(&value.to_le_bytes());
            }
            for page in 0..16 {
                let bytes = synthetic_permutation_page(500 + page as u32 + key_index as u32 * 32);
                keys[base + 0xF4 + page * 256..base + 0xF4 + (page + 1) * 256]
                    .copy_from_slice(&bytes);
            }
        }
        (tables, keys)
    }

    #[test]
    fn cipher_validation_rejects_non_permutation_tables() {
        let (mut tables, keys) = synthetic_material();
        tables[0] = tables[1];
        let error = CipherMaterial::new(&tables, &keys).err().unwrap();
        assert!(format!("{error:#}").contains("rpf9.crypto"));
    }

    #[test]
    fn cipher_decrypts_synthetic_material_deterministically() {
        let (tables, keys) = synthetic_material();
        let material = CipherMaterial::new(&tables, &keys).unwrap();
        assert_eq!(material.key_count(), 2);
        let schedule = material.schedule(0).unwrap();
        let block: [u8; 16] = [
            0x00, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd,
            0xee, 0xff,
        ];
        let decoded = schedule.decrypt_block(&block).unwrap();
        assert_eq!(decoded, [0xf1, 0xdc, 0x97, 0x5f, 0x8a, 0x62, 0xaf, 0x1c, 0x68, 0x4d, 0xc7, 0x3d, 0x30, 0x7d, 0xfd, 0x17]);
        let decoded_again = schedule.decrypt_block(&block).unwrap();
        assert_eq!(decoded, decoded_again);
        let iv = [0x5au8; 16];
        let cbc = schedule.decrypt_cbc(&[block, block].concat(), &iv).unwrap();
        assert_eq!(cbc.len(), 32);
        assert_eq!(cbc, vec![0xab, 0x86, 0xcd, 0x05, 0xd0, 0x38, 0xf5, 0x46, 0x32, 0x17, 0x9d, 0x67, 0x6a, 0x27, 0xa7, 0x4d, 0xf1, 0xcd, 0xb5, 0x6c, 0xce, 0x37, 0xc9, 0x6b, 0xe0, 0xd4, 0x6d, 0x86, 0xfc, 0xa0, 0x13, 0xe8]);
        let first_plain = schedule.decrypt_block(&block).unwrap();
        for index in 0..16 {
            assert_eq!(cbc[index], first_plain[index] ^ iv[index]);
            assert_eq!(cbc[16 + index], first_plain[index] ^ block[index]);
        }
    }

    #[test]
    fn align_helpers_match_expected() {
        assert_eq!(align8(0), 0);
        assert_eq!(align8(9), 16);
        assert_eq!(align16(1), 16);
        assert_eq!(align16(17), 32);
    }
}
