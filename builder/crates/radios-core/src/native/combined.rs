//! Combined multi-station family-86/166 building.

use std::collections::HashSet;
use std::path::PathBuf;

use anyhow::{Result, bail};
use serde_json::{Map, Value};

use crate::meta::SongMap;

use super::family86::build_family86;
use super::family166::{DEFAULT_GROUP, DEFAULT_PROVIDER, Family166, build_family166};
use super::resource::{Resource, joaat};

pub const TEXT_ID_BASE: i64 = 9_900_000;
pub const STREAM_NAME_BASE: i64 = 0x4000_0000;

#[derive(Debug, Clone)]
pub struct Batch {
    pub station: u32,
    pub group: u32,
    pub provider: u32,
    pub folder: String,
    pub name: String,
    pub namespace: String,
    pub meta_path: Option<PathBuf>,
    pub meta_songs: Option<SongMap>,
    pub count: Option<usize>,
    pub start: i64,
    pub duration_ms: i64,
    pub songs: Vec<String>,
}

impl Batch {
    pub fn new(station: u32) -> Self {
        Batch {
            station,
            group: DEFAULT_GROUP,
            provider: DEFAULT_PROVIDER,
            folder: String::new(),
            name: String::new(),
            namespace: String::new(),
            meta_path: None,
            meta_songs: None,
            count: None,
            start: 1,
            duration_ms: 215_500,
            songs: Vec::new(),
        }
    }
}

fn batch_names(batch: &Batch, meta_songs: &SongMap) -> Result<Vec<String>> {
    if !meta_songs.is_empty() {
        let mut names: Vec<String> = meta_songs.keys().map(|s| s.to_string()).collect();
        if let Some(count) = batch.count {
            names.truncate(count);
        }
        if names.is_empty() {
            bail!("{:#010x}: metadata has no songs", batch.station);
        }
        return Ok(names);
    }
    let count = batch.count.unwrap_or(100);
    if !(1..=4096).contains(&count) {
        bail!("--count must be between 1 and 4096 (runtime loader limit)");
    }
    Ok((batch.start..batch.start + count as i64)
        .map(|index| format!("song{index}").to_lowercase())
        .collect())
}

/// Append every batch's songs into one canonical family-86/166 pair.
pub fn build_combined(
    f86: &[u8],
    f166: &[u8],
    batches: &[Batch],
    verbose: bool,
) -> Result<(Vec<u8>, Vec<u8>, Value)> {
    if batches.is_empty() {
        bail!("at least one batch is required");
    }
    let mut f86 = f86.to_vec();
    let mut f166 = f166.to_vec();
    let mut all_songs: Vec<Value> = Vec::new();
    let mut station_manifests: Vec<Value> = Vec::new();
    let mut seen_names: HashSet<String> = HashSet::new();
    let mut global_song: i64 = 0;
    let stream_name_base: i64 = STREAM_NAME_BASE;

    for original_batch in batches {
        let mut batch = original_batch.clone();
        if batches.len() > 1 && batch.folder.is_empty() {
            batch.folder = format!("station_{:08x}", batch.station);
        }
        let start86 = Resource::parse(&f86)?;
        let start166 = Family166::parse(&f166)?;
        let data_start = start86.data_size;
        let row_start = start86.rows.len();
        let f166_size_start = start166.size;
        let f166_row_start = start166.rows.len();
        let f166_pair_start = start166.pairs.len();

        let meta_songs = batch.meta_songs.clone().unwrap_or_default();
        let names = batch_names(&batch, &meta_songs)?;
        let mut station_songs: Vec<Value> = Vec::new();
        for (index, name) in names.iter().enumerate().map(|(i, n)| (i + 1, n)) {
            if seen_names.contains(name) {
                bail!("duplicate song leaf across stations: '{}'", name);
            }
            seen_names.insert(name.clone());
            let meta = meta_songs.get_exact(name);
            let song_duration_ms = meta
                .and_then(|m| m.duration_ms)
                .filter(|value| *value != 0)
                .unwrap_or(batch.duration_ms);
            let display_title = meta
                .map(|m| m.title.clone())
                .unwrap_or_else(|| name.clone());
            let display_artists = meta
                .map(|m| m.artists.clone())
                .unwrap_or_else(|| vec![name.to_uppercase()]);

            let provider_key = joaat(&format!("{name}_PROVIDER"));
            let wave_key = joaat(&format!("{name}_WAVE"));
            let bank_key = joaat(&format!("{name}_BANK"));
            let slot_key = joaat(&format!("{name}_SLOT"));
            let wrapper_key = joaat(&format!("{name}_WRAPPER"));
            let stream_name_id = meta
                .and_then(|m| m.stream_name_id)
                .unwrap_or(stream_name_base + global_song);
            let text_id = meta
                .and_then(|m| m.text_id)
                .unwrap_or(TEXT_ID_BASE + global_song + 1);
            let stream_name_u32 = u32::try_from(stream_name_id)
                .map_err(|_| anyhow::anyhow!("stream_name_id out of range: {stream_name_id}"))?;
            let duration_u32 = u32::try_from(song_duration_ms)
                .map_err(|_| anyhow::anyhow!("duration_ms out of range: {song_duration_ms}"))?;
            let (new166, info166) = build_family166(
                &f166,
                name,
                duration_u32,
                batch.provider,
                provider_key,
                wave_key,
                stream_name_u32,
            )?;
            f166 = new166;
            global_song += 1;
            let bank_name = meta
                .map(|m| m.bank_name())
                .unwrap_or_else(|| name.to_uppercase());
            let tag_names = meta
                .map(|m| m.tag_names())
                .unwrap_or_else(|| vec![name.to_uppercase()]);
            let (new86, info86) = build_family86(
                &f86,
                batch.station,
                name,
                provider_key,
                batch.group,
                bank_key,
                slot_key,
                wrapper_key,
                Some(&bank_name),
                Some(&tag_names),
            )?;
            f86 = new86;
            let entry = serde_json::json!({
                "name": name,
                "title": display_title.clone(),
                "artist": display_artists.join(", "),
                "artists": display_artists.clone(),
                "album": meta.map(|m| m.album.clone()).unwrap_or_default(),
                "bpm": meta.and_then(|m| m.bpm),
                "beats_s": meta.map(|m| m.beats_s.clone()).unwrap_or_default(),
                "beat_sections": meta.map(|m| m.beat_sections.clone()).unwrap_or_default(),
                "energy": meta.map(|m| m.energy.clone()).unwrap_or_default(),
                "source": meta.map(|m| m.source.clone()).unwrap_or_default(),
                "duration_ms": song_duration_ms,
                "channel_id": format!("0x{:08x}", joaat(name) & 0x1FFF_FFFF),
                "text_id": text_id,
                "stream_name_id": format!("0x{stream_name_id:08x}"),
                "slot_key": format!("0x{slot_key:08x}"),
                "awc": format!("{name}.awc"),
                "station": format!("0x{:08x}", batch.station),
                "station_folder": batch.folder.clone(),
                "family86": info86,
                "family166": info166,
            });
            station_songs.push(entry.clone());
            all_songs.push(entry);
            if verbose && (index == 1 || index == names.len() || index % 10 == 0) {
                let folder_label = if batch.folder.is_empty() {
                    format!("0x{:08x}", batch.station)
                } else {
                    batch.folder.clone()
                };
                let handle = info86.get("handle").and_then(Value::as_str).unwrap_or("");
                println!(
                    "[{folder_label}] [{index}/{}] {name} title={display_title:?} handle={handle}",
                    names.len()
                );
            }
        }

        let end86 = Resource::parse(&f86)?;
        let end166 = Family166::parse(&f166)?;
        let station_manifest = serde_json::json!({
            "station": format!("0x{:08x}", batch.station),
            "group": format!("0x{:08x}", batch.group),
            "folder": batch.folder.clone(),
            "name": if batch.name.is_empty() { batch.folder.clone() } else { batch.name.clone() },
            "namespace": batch.namespace.clone(),
            "count": station_songs.len(),
            "duration_ms": station_songs
                .first()
                .and_then(|song| song.get("duration_ms"))
                .and_then(Value::as_i64)
                .unwrap_or(batch.duration_ms),
            "family86": {
                "data_start": data_start,
                "data_len": end86.data_size - data_start,
                "row_start": row_start,
                "row_count": end86.rows.len() - row_start,
                "data_size": end86.data_size,
                "rows": end86.rows.len(),
            },
            "family166": {
                "data_start": f166_size_start,
                "data_len": end166.size - f166_size_start,
                "row_start": f166_row_start,
                "row_count": end166.rows.len() - f166_row_start,
                "pair_start": f166_pair_start,
                "pair_count": end166.pairs.len() - f166_pair_start,
                "size": end166.size,
                "rows": end166.rows.len(),
            },
        });
        station_manifests.push(station_manifest);
    }

    let first_duration = all_songs
        .first()
        .and_then(|song| song.get("duration_ms"))
        .and_then(Value::as_i64)
        .unwrap_or(0);
    let mut manifest = Map::new();
    manifest.insert("version".to_string(), Value::from(2));
    manifest.insert("count".to_string(), Value::from(all_songs.len()));
    manifest.insert("duration_ms".to_string(), Value::from(first_duration));
    manifest.insert(
        "stations".to_string(),
        Value::Array(station_manifests.clone()),
    );
    manifest.insert("songs".to_string(), Value::Array(all_songs));
    if station_manifests.len() == 1 {
        manifest.insert(
            "station".to_string(),
            station_manifests[0]
                .get("station")
                .cloned()
                .unwrap_or(Value::Null),
        );
        manifest.insert(
            "group".to_string(),
            station_manifests[0]
                .get("group")
                .cloned()
                .unwrap_or(Value::Null),
        );
    }
    Ok((f86, f166, Value::Object(manifest)))
}
