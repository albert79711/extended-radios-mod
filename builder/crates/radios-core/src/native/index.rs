//! Compact ERIX index writer and compiled marker conversion.

use std::collections::HashMap;
use std::fs;
use std::path::Path;

use anyhow::{Result, anyhow, bail};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::awc::{self, TAG_BEAT};
use crate::json::{float_value, int_value, parse_int_base0, py_round, py_str, truthy};

use super::bundle::StationResult;
use super::resource::{Resource, joaat};

pub const NATIVE_INDEX_MAGIC: &[u8; 4] = b"ERIX";
pub const NATIVE_INDEX_VERSION: u32 = 1;

pub fn sha256_hex(data: &[u8]) -> String {
    let digest = Sha256::digest(data);
    hex::encode(digest)
}

/// Convert AWC 0xBD records to the compiled marker-child layout.
pub fn compiled_markers(awc_markers: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(awc_markers.len());
    let mut at = 0usize;
    while at + 16 <= awc_markers.len() {
        let chunk = &awc_markers[at..at + 16];
        let tag = u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
        if tag == TAG_BEAT {
            let bits = u32::from_le_bytes([chunk[4], chunk[5], chunk[6], chunk[7]]);
            let value = f32::from_bits(bits) as f64;
            let beats = py_round(value).max(1.0) as u32;
            let position = u32::from_le_bytes([chunk[8], chunk[9], chunk[10], chunk[11]]);
            out.extend_from_slice(&tag.to_le_bytes());
            out.extend_from_slice(&0u32.to_le_bytes());
            out.extend_from_slice(&position.to_le_bytes());
            out.extend_from_slice(&beats.to_le_bytes());
        } else {
            out.extend_from_slice(chunk);
        }
        at += 16;
        if at + 16 > awc_markers.len() {
            // Match the Python loop: a trailing partial record is ignored.
            if at < awc_markers.len() {
                break;
            }
        }
    }
    out
}

fn clean_label(text: &str) -> String {
    let cleaned: String = text
        .chars()
        .map(|ch| {
            if (ch as u32) < 0x20 || ch == '\u{7f}' {
                ' '
            } else {
                ch
            }
        })
        .collect();
    let bytes = cleaned.as_bytes();
    let mut len = bytes.len().min(255);
    while len > 0 && std::str::from_utf8(&bytes[..len]).is_err() {
        len -= 1;
    }
    String::from_utf8_lossy(&bytes[..len]).into_owned()
}

fn value_or_str<'a>(obj: &'a Map<String, Value>, key: &str, fallback: &'a str) -> String {
    match obj.get(key) {
        Some(v) if truthy(Some(v)) => py_str(v),
        _ => fallback.to_string(),
    }
}

fn parse_str_int_base0(value: &Value) -> Result<i64> {
    match value {
        Value::String(s) => parse_int_base0(s),
        other => int_value(other),
    }
}

pub fn write_native_index(
    path: &Path,
    station_results: &[StationResult],
    combined_manifest: &Value,
    _stock86_resource: &Resource,
    _native_summary: &Value,
) -> Result<Value> {
    let mut strings: Vec<u8> = Vec::new();
    let mut marker_blob: Vec<u8> = Vec::new();

    let add_string = |strings: &mut Vec<u8>, text: &str| -> (usize, usize) {
        let raw = text.as_bytes();
        let offset = strings.len();
        strings.extend_from_slice(raw);
        (offset, raw.len())
    };

    let mut station_index: HashMap<String, usize> = HashMap::new();
    let mut station_records: Vec<u8> = Vec::new();
    for (i, station) in station_results.iter().enumerate() {
        station_index.insert(station.station.hash.clone(), i);
        let (folder_off, folder_len) = add_string(&mut strings, &station.station.folder);
        let (ns_off, ns_len) = add_string(&mut strings, &station.station.namespace);
        let hash = parse_int_base0(&station.station.hash)? as u32;
        for value in [
            hash as u32,
            folder_off as u32,
            folder_len as u32,
            ns_off as u32,
            ns_len as u32,
            0,
            0,
            0,
        ] {
            station_records.extend_from_slice(&value.to_le_bytes());
        }
    }

    let combined_songs = combined_manifest
        .get("songs")
        .and_then(Value::as_array)
        .ok_or_else(|| anyhow!("combined manifest is missing songs"))?;
    let mut songs_by_hash: HashMap<String, usize> = HashMap::new();
    for song in combined_songs {
        let hash = song
            .get("station")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow!("manifest song is missing station"))?
            .to_string();
        *songs_by_hash.entry(hash).or_insert(0) += 1;
    }
    for station in station_results {
        let count = songs_by_hash
            .get(&station.station.hash)
            .copied()
            .unwrap_or(0);
        if count != station.songs.len() {
            bail!(
                "{}: combined manifest song count mismatch",
                station.station.folder
            );
        }
    }

    let mut marker_by_leaf: HashMap<String, Vec<u8>> = HashMap::new();
    for station in station_results {
        for song in &station.songs {
            let marker_bytes = song
                .info
                .as_ref()
                .map(|info| info.marker_bytes.clone())
                .unwrap_or_default();
            marker_by_leaf.insert(song.leaf.clone(), marker_bytes);
        }
    }

    let mut song_records: Vec<u8> = Vec::new();
    for song in combined_songs {
        let Some(obj) = song.as_object() else {
            bail!("manifest song must be an object");
        };
        let name = obj
            .get("name")
            .map(py_str)
            .ok_or_else(|| anyhow!("manifest song is missing name"))?;
        let title = clean_label(&value_or_str(obj, "title", &name));
        let artist = clean_label(&value_or_str(obj, "artist", ""));
        let station_hash = obj
            .get("station")
            .map(py_str)
            .ok_or_else(|| anyhow!("{name}: missing station"))?;
        let station_pos = station_index
            .get(&station_hash)
            .copied()
            .ok_or_else(|| anyhow!("{name}: unknown station {station_hash}"))?;
        let station_folder = value_or_str(obj, "station_folder", "");
        let text_id = match obj.get("text_id") {
            Some(v) if truthy(Some(v)) => int_value(v)?,
            _ => 0,
        };
        if text_id == 0 {
            bail!("{name}: missing text_id");
        }
        if text_id > 0xFF_FFFF {
            bail!("{name}: text_id {text_id} exceeds exact float range");
        }
        let stream_name_id = match obj.get("stream_name_id") {
            Some(v) if truthy(Some(v)) => parse_str_int_base0(v)?,
            _ => 0,
        };
        let slot_key = match obj.get("slot_key") {
            Some(v) if truthy(Some(v)) => parse_str_int_base0(v)?,
            _ => joaat(&format!("{name}_SLOT")) as i64,
        };
        let channel_id = match obj.get("channel_id") {
            Some(v) if truthy(Some(v)) => parse_str_int_base0(v)?,
            _ => 0,
        };
        let duration_ms = obj
            .get("duration_ms")
            .ok_or_else(|| anyhow!("{name}: missing duration_ms"))
            .and_then(int_value)?;
        let bpm = match obj.get("bpm") {
            Some(v) if truthy(Some(v)) => Some(float_value(v)?),
            _ => None,
        };
        let bpm_milli = match bpm {
            Some(value) => py_round(value * 1000.0) as i64,
            None => 0,
        };
        let title_label = awc::joaat(&format!("{text_id}S"));
        let artist_label = awc::joaat(&format!("{text_id}A"));
        let (leaf_off, leaf_len) = add_string(&mut strings, &name);
        let (title_off, title_len) = add_string(&mut strings, &title);
        let (artist_off, artist_len) = add_string(&mut strings, &artist);
        let _ = &station_folder;
        let awc_rel = format!("banks/{name}.awc");
        let (awc_off, awc_len) = add_string(&mut strings, &awc_rel);
        let marker_bytes =
            compiled_markers(marker_by_leaf.get(&name).map(Vec::as_slice).unwrap_or(&[]));
        let marker_off = marker_blob.len();
        marker_blob.extend_from_slice(&marker_bytes);
        let fields: [u32; 20] = [
            station_pos as u32,
            text_id as u32,
            stream_name_id as u32,
            slot_key as u32,
            channel_id as u32,
            duration_ms as u32,
            bpm_milli as u32,
            title_label,
            artist_label,
            leaf_off as u32,
            leaf_len as u32,
            awc_off as u32,
            awc_len as u32,
            title_off as u32,
            title_len as u32,
            artist_off as u32,
            artist_len as u32,
            marker_off as u32,
            marker_bytes.len() as u32,
            0,
        ];
        for value in fields {
            song_records.extend_from_slice(&value.to_le_bytes());
        }
    }

    let station_count = station_results.len() as u32;
    let song_count = combined_songs.len() as u32;
    let header_len = 64usize;
    let stations_off = header_len;
    let songs_off = stations_off + station_records.len();
    let strings_off = songs_off + song_records.len();
    let markers_off = strings_off + strings.len();
    let mut blob = Vec::new();
    blob.extend_from_slice(NATIVE_INDEX_MAGIC);
    let header_fields: [u32; 15] = [
        NATIVE_INDEX_VERSION,
        station_count,
        song_count,
        stations_off as u32,
        songs_off as u32,
        strings_off as u32,
        strings.len() as u32,
        markers_off as u32,
        marker_blob.len() as u32,
        0,
        0,
        0,
        0,
        0,
        0,
    ];
    for value in header_fields {
        blob.extend_from_slice(&value.to_le_bytes());
    }
    if blob.len() != header_len {
        bail!("index header length mismatch");
    }
    blob.extend_from_slice(&station_records);
    blob.extend_from_slice(&song_records);
    blob.extend_from_slice(&strings);
    blob.extend_from_slice(&marker_blob);
    fs::write(path, &blob)?;
    Ok(json!({
        "file": "index.bin",
        "bytes": blob.len(),
        "sha256": sha256_hex(&blob),
        "stations": station_count,
        "songs": song_count,
        "format": "ERIX/1",
    }))
}
