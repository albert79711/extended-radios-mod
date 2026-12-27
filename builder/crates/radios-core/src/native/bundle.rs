//! Prepared-tree bundle assembly: station discovery, AWC encoding/validation,
//! native resource merge, ERIX index and manifest/report output.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::sync::atomic::{AtomicUsize, Ordering};

use anyhow::{Context, Result, anyhow, bail};
use serde_json::{Map, Value, json};
use unicode_normalization::UnicodeNormalization;

use crate::path_util::{canonicalize_normalized, normalize_path, path_text};
use crate::awc::{self, AwcEncodeOptions, AwcInfo, encode_awc_from_audio_with_duration_with_program};
use crate::jobs::{BuildEvent, BuildStage};
use crate::json::{float_value, int_value, parse_int_base0, py_repr, py_round, py_str, truthy};
use crate::meta::SongMap;
use crate::meta::{self, SongMeta};

use super::combined::{Batch, STREAM_NAME_BASE, TEXT_ID_BASE, build_combined_with_members};
use super::family166::{DEFAULT_GROUP, DEFAULT_PROVIDER, Family166};
use super::index::{sha256_hex, write_native_index};
use super::resource::{Resource, bank_name, find_station, u32_at};

pub const AUDIO_SUFFIXES: [&str; 7] = [".mp3", ".flac", ".wav", ".ogg", ".opus", ".m4a", ".aac"];
pub const DEFAULT_STATION_FOLDER: &str = "flash_fm";
pub const DEFAULT_BITRATE: u32 = 120_000;
pub const MAX_SONGS: usize = 4096;
pub const SOFT_SONG_WARNING: usize = 1000;
pub const BUNDLE_DIR: &str = "extended-radios";

fn log_message(options: &BuildOptions, message: &str) {
    if let Some(callback) = &options.log_callback {
        callback(message);
    }
    if !options.quiet {
        println!("{message}");
    }
}

fn expand_tilde(path: &Path) -> PathBuf {
    let raw = path.to_string_lossy();
    if raw == "~" || raw.starts_with("~/") {
        if let Ok(home) = std::env::var("HOME") {
            let mut result = PathBuf::from(home);
            if raw.len() > 2 {
                result.push(&raw[2..]);
            }
            return result;
        }
    }
    path.to_path_buf()
}

fn lexically_clean(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push("..");
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn absolute_resolved(path: &Path) -> Result<PathBuf> {
    let expanded = expand_tilde(path);
    let absolute = if expanded.is_absolute() {
        expanded
    } else {
        std::env::current_dir()?.join(expanded)
    };
    if absolute.exists() {
        Ok(canonicalize_normalized(&absolute))
    } else {
        Ok(normalize_path(&lexically_clean(&absolute)))
    }
}

#[derive(Clone)]
pub struct BuildOptions {
    pub station_folder: Option<String>,
    pub station: Option<String>,
    pub allow_talk: bool,
    pub station_map: Option<PathBuf>,
    pub awc_dir: Option<PathBuf>,
    pub stock_dir: Option<PathBuf>,
    pub family86: Option<PathBuf>,
    pub family166: Option<PathBuf>,
    pub bitrate: u32,
    pub jobs: usize,
    pub plugin: Option<PathBuf>,
    pub ini: Option<PathBuf>,
    pub no_decode: bool,
    pub keep_build: bool,
    pub target_stations: Vec<String>,
    pub quiet: bool,
    pub encoder: Option<String>,
    pub ffmpeg: Option<PathBuf>,
    pub ffprobe: Option<PathBuf>,
    /// Optional log callback for UI/job progress. Called even when `quiet`.
    pub log_callback: Option<Arc<dyn Fn(&str) + Send + Sync>>,
    /// Optional structured event callback for live per-song status.
    pub event_callback: Option<Arc<dyn Fn(BuildEvent) + Send + Sync>>,
}

impl std::fmt::Debug for BuildOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BuildOptions")
            .field("station_folder", &self.station_folder)
            .field("station", &self.station)
            .field("allow_talk", &self.allow_talk)
            .field("stock_dir", &self.stock_dir)
            .field("family86", &self.family86)
            .field("family166", &self.family166)
            .field("bitrate", &self.bitrate)
            .field("jobs", &self.jobs)
            .field("plugin", &self.plugin)
            .field("ini", &self.ini)
            .field("no_decode", &self.no_decode)
            .field("keep_build", &self.keep_build)
            .field("target_stations", &self.target_stations)
            .field("quiet", &self.quiet)
            .field("ffmpeg", &self.ffmpeg)
            .field("ffprobe", &self.ffprobe)
            .finish_non_exhaustive()
    }
}

impl Default for BuildOptions {
    fn default() -> Self {
        BuildOptions {
            station_folder: None,
            station: None,
            allow_talk: false,
            station_map: None,
            awc_dir: None,
            stock_dir: None,
            family86: None,
            family166: None,
            bitrate: DEFAULT_BITRATE,
            jobs: 0,
            plugin: None,
            ini: None,
            no_decode: false,
            keep_build: false,
            target_stations: Vec::new(),
            quiet: false,
            encoder: None,
            ffmpeg: None,
            ffprobe: None,
            log_callback: None,
            event_callback: None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct StationDesc {
    pub folder: String,
    pub dir: PathBuf,
    pub hash: String,
    pub name: String,
    pub namespace: String,
    pub kind: String,
}

#[derive(Debug, Clone, Default)]
pub struct StationMap {
    rows: Vec<(String, Map<String, Value>)>,
}

impl StationMap {
    pub fn insert(&mut self, folder_slug: String, row: Map<String, Value>) {
        if let Some((_, existing)) = self.rows.iter_mut().find(|(key, _)| *key == folder_slug) {
            *existing = row;
        } else {
            self.rows.push((folder_slug, row));
        }
    }

    pub fn row(&self, folder: &str) -> Option<&Map<String, Value>> {
        let slug = station_slug(folder);
        self.rows
            .iter()
            .find(|(key, _)| *key == slug)
            .map(|(_, row)| row)
    }

    pub fn rows(&self) -> &[(String, Map<String, Value>)] {
        &self.rows
    }
}

/// Sanitize a filename stem into the stable AWC leaf.
pub fn sanitize_leaf(stem: &str) -> String {
    let normalized: String = stem.nfkd().filter(|ch| ch.is_ascii()).collect();
    let lowered = normalized.to_ascii_lowercase();
    let mut out = String::new();
    let mut in_separator = false;
    for ch in lowered.chars() {
        if ch.is_ascii_lowercase() || ch.is_ascii_digit() {
            out.push(ch);
            in_separator = false;
        } else if !in_separator && !out.is_empty() {
            out.push('_');
            in_separator = true;
        }
    }
    while out.ends_with('_') {
        out.pop();
    }
    if out.len() > 48 {
        out.truncate(48);
        while out.ends_with('_') {
            out.pop();
        }
    }
    if out.is_empty() {
        "song".to_string()
    } else {
        out
    }
}

pub fn station_slug(text: &str) -> String {
    let normalized: String = text.nfkd().filter(|ch| ch.is_ascii()).collect();
    let lowered = normalized.to_ascii_lowercase();
    let mut out = String::new();
    let mut in_separator = false;
    for ch in lowered.chars() {
        if ch.is_ascii_lowercase() || ch.is_ascii_digit() {
            out.push(ch);
            in_separator = false;
        } else if !in_separator && !out.is_empty() {
            out.push('_');
            in_separator = true;
        }
    }
    while out.ends_with('_') {
        out.pop();
    }
    out
}

fn is_audio(path: &Path) -> bool {
    if !path.is_file() {
        return false;
    }
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    let suffix = format!(".{}", ext.to_lowercase());
    AUDIO_SUFFIXES.contains(&suffix.as_str())
}

pub fn load_station_map(extra: Option<&Path>) -> Result<StationMap> {
    let mut stations = StationMap::default();
    let raw: Value = serde_json::from_str(crate::embedded_assets::STATION_FOLDERS_JSON)?;
    if let Some(rows) = raw.get("stations").and_then(Value::as_object) {
        for (folder, row) in rows {
            if let Some(map) = row.as_object() {
                stations.insert(station_slug(folder), map.clone());
            }
        }
    }
    if let Some(extra) = extra {
        let path = expand_tilde(extra);
        let text = fs::read_to_string(&path)
            .with_context(|| format!("cannot read station map {}", path.display()))?;
        let raw: Value = serde_json::from_str(&text)
            .map_err(|err| anyhow!("cannot read station map {}: {err}", path.display()))?;
        let Some(root) = raw.as_object() else {
            bail!(
                "cannot read station map {}: expected a JSON object",
                path.display()
            );
        };
        let rows = root
            .get("stations")
            .and_then(Value::as_object)
            .unwrap_or(root);
        for (folder, row) in rows {
            let map = match row {
                Value::Object(map) => map.clone(),
                Value::String(hash) => {
                    let mut map = Map::new();
                    map.insert("hash".to_string(), Value::String(hash.clone()));
                    map
                }
                _ => bail!(
                    "cannot read station map {}: bad row for {folder}",
                    path.display()
                ),
            };
            stations.insert(station_slug(folder), map);
        }
    }
    Ok(stations)
}

fn merge_maps(base: &Map<String, Value>, overlay: &Map<String, Value>) -> Map<String, Value> {
    let mut out = base.clone();
    for (key, value) in overlay {
        out.insert(key.clone(), value.clone());
    }
    out
}

fn folder_title(folder: &str) -> String {
    let spaced = folder.replace('_', " ");
    spaced
        .split_whitespace()
        .map(|word| {
            let mut chars = word.chars();
            match chars.next() {
                Some(first) => {
                    let mut out = first.to_uppercase().collect::<String>();
                    out.push_str(&chars.as_str().to_lowercase());
                    out
                }
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn station_hash_value(value: &Value) -> Result<i64> {
    match value {
        Value::String(s) => parse_int_base0(s),
        other => int_value(other),
    }
}

pub fn resolve_station(
    folder: &str,
    station_dir: &Path,
    options: &BuildOptions,
    station_map: &StationMap,
    single: bool,
) -> Result<StationDesc> {
    let mut row: Map<String, Value> = station_map.row(folder).cloned().unwrap_or_default();
    let override_path = station_dir.join("station.json");
    if override_path.is_file() {
        let raw = fs::read_to_string(&override_path)
            .with_context(|| format!("bad {}", override_path.display()))?;
        let data: Value = serde_json::from_str(&raw)
            .map_err(|err| anyhow!("bad {}: {err}", override_path.display()))?;
        let Some(map) = data.as_object() else {
            bail!("{} must contain a JSON object", override_path.display());
        };
        row = merge_maps(&row, map);
    }

    let mut station_value: Option<Value> = if single {
        options
            .station
            .as_ref()
            .filter(|value| !value.is_empty())
            .map(|value| Value::String(value.clone()))
    } else {
        None
    };
    if !truthy(station_value.as_ref()) {
        station_value = row.get("hash").cloned();
    }
    if !truthy(station_value.as_ref()) {
        for (_key, candidate) in station_map.rows() {
            let candidate_name = candidate
                .get("name")
                .map(|value| py_str(value))
                .unwrap_or_default();
            if station_slug(&candidate_name) == station_slug(folder) {
                station_value = candidate.get("hash").cloned();
                let mut merged = candidate.clone();
                for (key, value) in &row {
                    merged.insert(key.clone(), value.clone());
                }
                row = merged;
                break;
            }
        }
    }
    if !truthy(station_value.as_ref()) {
        bail!(
            "unknown station folder {}; add {} with {{\"hash\": \"0x...\", \"namespace\": \"Core.RadioStation....\"}} or pass --station",
            py_repr(&Value::String(folder.to_string())),
            override_path.display()
        );
    }
    let station_value = station_value.unwrap();
    let value = station_hash_value(&station_value)
        .map_err(|_| anyhow!("bad station hash {} for {folder}", py_repr(&station_value)))?;
    let namespace = match row.get("namespace") {
        Some(v) if truthy(Some(v)) => py_str(v),
        _ => format!("Core.RadioStation.{folder}"),
    };
    let name = match row.get("name") {
        Some(v) if truthy(Some(v)) => py_str(v),
        _ => folder_title(folder),
    };
    let kind = match row.get("kind") {
        Some(v) if truthy(Some(v)) => py_str(v),
        _ => "unknown".to_string(),
    };
    Ok(StationDesc {
        folder: folder.to_string(),
        dir: station_dir.to_path_buf(),
        hash: format!("0x{:08x}", value as u32),
        name,
        namespace,
        kind,
    })
}

fn load_prepared_sources(target: &Path) -> Result<BTreeMap<String, Vec<String>>> {
    let path = target.join("library-sources.json");
    if !path.is_file() {
        return Ok(BTreeMap::new());
    }
    let raw = fs::read_to_string(&path)
        .with_context(|| format!("cannot read {}", path.display()))?;
    let value: Value = serde_json::from_str(&raw)
        .map_err(|err| anyhow!("cannot parse {}: {err}", path.display()))?;
    let mut out = BTreeMap::new();
    if let Some(songs) = value.get("songs").and_then(Value::as_object) {
        for (filename, stations) in songs {
            let list: Vec<String> = stations
                .as_array()
                .map(|items| {
                    items
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();
            if !list.is_empty() {
                out.insert(filename.clone(), list);
            }
        }
    }
    Ok(out)
}

pub fn discover_stations(
    target: &Path,
    options: &BuildOptions,
) -> Result<(Vec<StationDesc>, bool)> {
    let station_map = load_station_map(options.station_map.as_deref())?;
    let mut root_audio = false;
    if target.is_dir() {
        for entry in fs::read_dir(target)? {
            let path = entry?.path();
            if is_audio(&path) {
                root_audio = true;
                break;
            }
        }
    }
    if let Some(folder) = &options.station_folder {
        let folder_dir = target.join(folder);
        let mut nested_audio = false;
        if folder_dir.is_dir() {
            for entry in fs::read_dir(&folder_dir)? {
                if is_audio(&entry?.path()) {
                    nested_audio = true;
                    break;
                }
            }
        }
        let flat = !nested_audio;
        if flat && !root_audio {
            bail!(
                "{} has no {}/ folder with audio and no audio at its root",
                target.display(),
                folder
            );
        }
        let station_dir = if flat {
            target.to_path_buf()
        } else {
            folder_dir
        };
        let station = resolve_station(folder, &station_dir, options, &station_map, true)?;
        if station.kind == "talk" && !options.allow_talk {
            bail!(
                "{folder} is a talk station; its music group is not 0xB2. Pass --allow-talk only for an explicit experiment."
            );
        }
        return Ok((vec![station], flat));
    }
    if root_audio {
        let folder = options
            .station_folder
            .clone()
            .unwrap_or_else(|| DEFAULT_STATION_FOLDER.to_string());
        let station = resolve_station(&folder, target, options, &station_map, true)?;
        if station.kind == "talk" && !options.allow_talk {
            bail!(
                "{folder} is a talk station; its music group is not 0xB2. Pass --allow-talk only for an explicit experiment."
            );
        }
        return Ok((vec![station], true));
    }

    let mut directories: Vec<(String, PathBuf)> = Vec::new();
    for entry in fs::read_dir(target)? {
        let path = entry?.path();
        if !path.is_dir() {
            continue;
        }
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        if name.starts_with('.') {
            continue;
        }
        let mut has_audio = false;
        for child in fs::read_dir(&path)? {
            if is_audio(&child?.path()) {
                has_audio = true;
                break;
            }
        }
        if has_audio {
            directories.push((name, path));
        }
    }
    directories.sort_by(|a, b| a.0.to_lowercase().cmp(&b.0.to_lowercase()));
    if directories.is_empty() {
        bail!(
            "no station folders with audio found under {}",
            target.display()
        );
    }

    let mut stations = Vec::new();
    let mut seen: HashMap<String, String> = HashMap::new();
    for (folder, path) in directories {
        let station = match resolve_station(&folder, &path, options, &station_map, false) {
            Ok(station) => station,
            Err(err) => {
                if path.join("station.json").is_file() {
                    return Err(err);
                }
                log_message(options, &format!("  skip {folder}: {err}"));
                continue;
            }
        };
        if let Some(other) = seen.get(&station.hash) {
            bail!("{} and {} both map to {}", folder, other, station.hash);
        }
        if station.kind == "talk" && !options.allow_talk {
            log_message(
                options,
                &format!("  skip {folder}: talk station; its music group is not 0xB2"),
            );
            continue;
        }
        if station.kind == "premixed" {
            log_message(
                options,
                &format!(
                    "  note: {folder} is premixed; custom songs rotate normally, its native pool is one long premixed bank (rarely reached with many customs), and once reached it plays in full until the game resets radio use (idle timeout or save load)"
                ),
            );
        }
        seen.insert(station.hash.clone(), folder);
        stations.push(station);
    }
    if stations.is_empty() {
        bail!("no recognised station folders under {}", target.display());
    }
    Ok((stations, false))
}

pub fn probe_duration(path: &Path) -> Result<f64> {
    probe_duration_with(path, None)
}

pub fn probe_duration_with(path: &Path, ffprobe: Option<&Path>) -> Result<f64> {
    let mut command = Command::new(ffprobe.unwrap_or_else(|| Path::new("ffprobe")));
    command
        .args([
            "-v",
            "error",
            "-show_entries",
            "format=duration",
            "-of",
            "default=nw=1:nk=1",
        ])
        .arg(path);
    crate::media::hide_console_window(&mut command);
    let output = command
        .output()
        .map_err(|err| {
            anyhow!(
                "cannot read duration of {}: {err}; ffmpeg/ffprobe must be on PATH",
                path.display()
            )
        })?;
    if !output.status.success() {
        bail!(
            "cannot read duration of {}: ffprobe exited with {}; ffmpeg/ffprobe must be on PATH",
            path.display(),
            output.status.code().unwrap_or(-1)
        );
    }
    let text = String::from_utf8_lossy(&output.stdout).trim().to_string();
    text.parse::<f64>().map_err(|err| {
        anyhow!(
            "cannot read duration of {}: {err}; ffmpeg/ffprobe must be on PATH",
            path.display()
        )
    })
}

#[derive(Debug, Clone)]
pub struct SongInput {
    pub leaf: String,
    pub audio: PathBuf,
    pub meta_path: Option<PathBuf>,
    pub entry: Map<String, Value>,
    pub source_duration_s: f64,
    pub text_id: Option<i64>,
    pub stream_name_id: Option<i64>,
    pub encoded_duration_s: Option<f64>,
    pub awc_path: Option<PathBuf>,
    pub title: Option<String>,
    pub artist: Option<String>,
    pub bpm: Option<f64>,
    pub info: Option<AwcInfo>,
}

pub fn collect_songs(
    station_dir: &Path,
    target: &Path,
    used: &mut HashSet<String>,
    _leaf_prefix: Option<&str>,
    reserved: Option<&HashSet<String>>,
    options: &BuildOptions,
) -> Result<Vec<SongInput>> {
    let mut files: Vec<PathBuf> = Vec::new();
    for entry in fs::read_dir(station_dir)? {
        let path = entry?.path();
        if is_audio(&path) {
            files.push(path);
        }
    }
    files.sort_by(|a, b| {
        a.file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .to_lowercase()
            .cmp(
                &b.file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .to_lowercase(),
            )
    });
    if files.is_empty() {
        return Ok(Vec::new());
    }
    if files.len() > MAX_SONGS {
        bail!(
            "{} songs exceeds the {MAX_SONGS}-song loader limit",
            files.len()
        );
    }
    if files.len() > SOFT_SONG_WARNING {
        let name = station_dir
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        log_message(
            options,
            &format!(
                "  note: {} songs in {name}; this is above the tested {SOFT_SONG_WARNING}-song scale",
                files.len()
            ),
        );
    }

    let mut taken = used.clone();
    if let Some(reserved) = reserved {
        taken.extend(reserved.iter().cloned());
    }
    let mut songs = Vec::new();
    for path in files {
        let stem = path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        let mut leaf = sanitize_leaf(&stem);
        if taken.contains(&leaf) {
            let base = leaf.clone();
            leaf = format!("{base}_custom");
            let mut n = 2;
            while taken.contains(&leaf) {
                leaf = format!("{base}_custom_{n}");
                n += 1;
            }
            log_message(
                options,
                &format!(
                    "  renamed colliding leaf {} -> {}",
                    py_repr(&Value::String(base)),
                    py_repr(&Value::String(leaf.clone()))
                ),
            );
        }
        taken.insert(leaf.clone());
        used.insert(leaf.clone());

        let meta_path = crate::sidecar::find(&path);
        let meta_obj = if let Some(meta_path) = &meta_path {
            let raw = fs::read_to_string(meta_path)
                .map_err(|err| anyhow!("bad metadata {}: {err}", meta_path.display()))?;
            let data: Value = serde_json::from_str(&raw)
                .map_err(|err| anyhow!("bad metadata {}: {err}", meta_path.display()))?;
            let Some(obj) = data.as_object() else {
                bail!("{} must contain a JSON object", meta_path.display());
            };
            let explicit = match obj.get("name") {
                Some(v) if truthy(Some(v)) => py_str(v),
                _ => String::new(),
            };
            if !explicit.is_empty() && sanitize_leaf(&explicit) != leaf {
                let meta_name = meta_path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                log_message(
                    options,
                    &format!(
                        "  note: {meta_name} name={} ignored; using file stem leaf {}",
                        py_repr(&Value::String(explicit)),
                        py_repr(&Value::String(leaf.clone()))
                    ),
                );
            }
            obj.clone()
        } else {
            Map::new()
        };

        let duration_s = if let Some(value) = meta_obj.get("duration_ms") {
            if !value.is_null() {
                float_value(value)? / 1000.0
            } else if let Some(value) = meta_obj.get("duration_s") {
                if !value.is_null() {
                    float_value(value)?
                } else {
                    probe_duration_with(&path, options.ffprobe.as_deref())?
                }
            } else {
                probe_duration_with(&path, options.ffprobe.as_deref())?
            }
        } else if let Some(value) = meta_obj.get("duration_s") {
            if !value.is_null() {
                float_value(value)?
            } else {
                probe_duration_with(&path, options.ffprobe.as_deref())?
            }
        } else {
            probe_duration_with(&path, options.ffprobe.as_deref())?
        };

        let mut entry = meta_obj;
        entry.insert("name".to_string(), Value::String(leaf.clone()));
        let relative = path
            .strip_prefix(target)
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|_| path.to_string_lossy().into_owned());
        entry.insert("source".to_string(), Value::String(relative));
        entry.insert(
            "duration_ms".to_string(),
            Value::from(py_round(duration_s * 1000.0) as i64),
        );
        songs.push(SongInput {
            leaf,
            audio: path,
            meta_path,
            entry,
            source_duration_s: duration_s,
            text_id: None,
            stream_name_id: None,
            encoded_duration_s: None,
            awc_path: None,
            title: None,
            artist: None,
            bpm: None,
            info: None,
        });
    }
    Ok(songs)
}

pub fn write_batch(path: &Path, station: &StationDesc, songs: &[SongInput]) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut batch = Map::new();
    batch.insert("version".to_string(), Value::from(1));
    batch.insert("station".to_string(), Value::String(station.hash.clone()));
    batch.insert(
        "station_folder".to_string(),
        Value::String(station.folder.clone()),
    );
    batch.insert(
        "station_name".to_string(),
        Value::String(station.name.clone()),
    );
    batch.insert(
        "namespace".to_string(),
        Value::String(station.namespace.clone()),
    );
    let mut defaults = Map::new();
    defaults.insert("artist".to_string(), Value::String("Unknown".to_string()));
    defaults.insert("album".to_string(), Value::String(String::new()));
    batch.insert("defaults".to_string(), Value::Object(defaults));
    batch.insert(
        "songs".to_string(),
        Value::Array(
            songs
                .iter()
                .map(|song| Value::Object(song.entry.clone()))
                .collect(),
        ),
    );
    fs::write(
        path,
        serde_json::to_string_pretty(&Value::Object(batch))? + "\n",
    )?;
    Ok(())
}

#[derive(Debug, Clone)]
struct EncodeTask {
    leaf: String,
    station_folder: String,
    filename: String,
    audio: PathBuf,
    meta: SongMeta,
    awc_path: PathBuf,
    meta_missing: bool,
    source_duration_s: f64,
}

fn emit_encode_song(
    options: &BuildOptions,
    task: &EncodeTask,
    status: &str,
    message: Option<String>,
    index: usize,
    total: usize,
) {
    if let Some(callback) = &options.event_callback {
        callback(BuildEvent::song(
            BuildStage::Encode,
            Some(task.station_folder.clone()),
            task.filename.clone(),
            status,
            message,
            index,
            total,
        ));
    }
}

fn emit_encode_result(
    options: &BuildOptions,
    task: &EncodeTask,
    result: &Result<(f64, usize, Vec<String>)>,
    index: usize,
    total: usize,
) {
    match result {
        Ok((duration, size, _)) => emit_encode_song(
            options,
            task,
            "encoded",
            Some(format!(
                "{duration:.2}s · {:.2} MiB",
                *size as f64 / 1024.0 / 1024.0
            )),
            index,
            total,
        ),
        Err(err) => emit_encode_song(
            options,
            task,
            "error",
            Some(format!("{err:#}")),
            index,
            total,
        ),
    }
}

fn encode_song(song: &EncodeTask, options: &BuildOptions) -> Result<(f64, usize, Vec<String>)> {
    let seconds = match song.meta.duration_ms {
        Some(duration_ms) if duration_ms != 0 => duration_ms as f64 / 1000.0,
        _ => song.source_duration_s,
    };
    let sections = meta::beat_sections_seconds(&song.meta, seconds);
    let awc_options = AwcEncodeOptions {
        name: song.meta.name.clone(),
        seconds: Some(seconds),
        bitrate: options.bitrate,
        vbr: false,
        extra: vec![0, 0, 0],
        descriptor_unknown: 0x11,
        track_id: song.meta.text_id,
        bpm: song.meta.bpm,
        beats_s: song.meta.beats_s.clone(),
        beat_sections: Some(sections),
        energy: song.meta.energy.clone(),
        intro_s: song.meta.intro_s,
        outro_s: song.meta.outro_s,
        dj_s: song.meta.dj_s.clone(),
        beat_offset_s: 0.0,
    };
    let (blob, duration) = encode_awc_from_audio_with_duration_with_program(
        &song.audio,
        &awc_options,
        options.ffmpeg.as_deref(),
    )?;
    if let Some(parent) = song.awc_path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(&song.awc_path, &blob)?;
    let size = blob.len();
    let mut warnings = Vec::new();
    if song.meta_missing {
        warnings.push(format!(
            "{}: no metadata sidecar; filename/Unknown fallback used",
            song.leaf
        ));
    }
    if (duration - song.source_duration_s).abs() > 0.1 {
        warnings.push(format!(
            "{}: requested {:.2}s, encoded {:.2}s (trim/pad)",
            song.leaf, song.source_duration_s, duration
        ));
    }
    if song.meta.bpm.is_none() && song.meta.beats_s.is_empty() {
        warnings.push(format!(
            "{}: no BPM/beats; 120 BPM fallback used",
            song.leaf
        ));
    }
    if song.meta.energy.is_empty() {
        warnings.push(format!(
            "{}: no energy markers; thirds fallback used",
            song.leaf
        ));
    }
    Ok((duration, size, warnings))
}

pub fn validate_song(
    path: &Path,
    leaf: &str,
    expected_seconds: f64,
    decode: bool,
    decode_warned: &mut bool,
) -> Result<(AwcInfo, Vec<String>)> {
    let data = fs::read(path)?;
    let mut info = awc::parse_awc_info(&data)?;
    let mut warnings = Vec::new();
    info.duration_s = Some(info.samples as f64 / 2.0 / info.rate as f64);
    let want = awc::joaat(leaf) & 0x1FFF_FFFF;
    if info.channel_id != want {
        warnings.push(format!(
            "{leaf}: channel id 0x{:08x} != expected 0x{want:08x}",
            info.channel_id
        ));
    }
    if info.rate != 48_000 || info.codec != 0x0B || info.mode != 2 {
        warnings.push(format!(
            "{leaf}: descriptor rate/codec/channels={}/{}/{}",
            info.rate, info.codec, info.mode
        ));
    }
    if (info.duration_s.unwrap() - expected_seconds).abs() > 0.05 {
        warnings.push(format!(
            "{leaf}: AWC duration {:.3}s != encoded {:.3}s",
            info.duration_s.unwrap(),
            expected_seconds
        ));
    }
    if info.markers.get("BEAT").copied().unwrap_or(0) == 0 {
        warnings.push(format!("{leaf}: no BEAT markers"));
    }
    if ["LOW", "MEDIUM", "HIGH"]
        .iter()
        .all(|level| info.markers.get(*level).copied().unwrap_or(0) == 0)
    {
        warnings.push(format!("{leaf}: no energy markers"));
    }
    match awc::read_stock_awc(&data) {
        Ok(stock) => {
            info.packets = Some(stock.packets.len());
            let mut sizes: BTreeMap<usize, usize> = BTreeMap::new();
            for packet in &stock.packets {
                *sizes.entry(packet.len()).or_insert(0) += 1;
            }
            if !sizes.contains_key(&300) {
                let rendered = sizes
                    .iter()
                    .map(|(size, count)| format!("{size}: {count}"))
                    .collect::<Vec<_>>()
                    .join(", ");
                warnings.push(format!(
                    "{leaf}: no 300-byte CBR packets (sizes={{{rendered}}})"
                ));
            }
            if decode && !stock.packets.is_empty() {
                info.decode_skipped =
                    Some("libopus is unavailable (ffmpeg encoding still works)".to_string());
                if !*decode_warned {
                    *decode_warned = true;
                    warnings.push(
                        "decode check skipped: libopus is unavailable (ffmpeg encoding still works)"
                            .to_string(),
                    );
                }
            }
            info.packet_sizes = Some(sizes);
        }
        Err(err) => {
            warnings.push(format!("{leaf}: AWC parse/decode failed: {err}"));
        }
    }
    Ok((info, warnings))
}

#[derive(Debug, Clone)]
pub struct StationResult {
    pub station: StationDesc,
    pub songs: Vec<SongInput>,
    pub batch_path: PathBuf,
    pub awc_dir: PathBuf,
    pub warnings: Vec<String>,
}

#[allow(clippy::too_many_arguments)]
fn build_station(
    station: &StationDesc,
    target: &Path,
    out: &Path,
    awc_root: &Path,
    options: &BuildOptions,
    used_leaves: &mut HashSet<String>,
    reserved_leaves: Option<&HashSet<String>>,
    global_song_start: i64,
    decode_warned: &mut bool,
) -> Result<StationResult> {
    log_message(
        options,
        &format!(
            "[station] {} ({}) -> {}",
            station.name, station.folder, station.hash
        ),
    );
    let mut songs = collect_songs(
        &station.dir,
        target,
        used_leaves,
        Some(&station.folder),
        reserved_leaves,
        options,
    )?;
    if songs.is_empty() {
        log_message(options, "  0 songs");
        let build_dir = out.join("build").join(&station.folder);
        fs::create_dir_all(&build_dir)?;
        let awc_dir = awc_root.join(&station.folder);
        fs::create_dir_all(&awc_dir)?;
        return Ok(StationResult {
            station: station.clone(),
            songs,
            batch_path: build_dir.join("meta.json"),
            awc_dir,
            warnings: Vec::new(),
        });
    }
    for (offset, song) in songs.iter_mut().enumerate() {
        let global_index = global_song_start + offset as i64;
        let text_id = TEXT_ID_BASE + global_index + 1;
        let stream_name_id = STREAM_NAME_BASE + global_index;
        song.text_id = Some(text_id);
        song.stream_name_id = Some(stream_name_id);
        song.entry
            .insert("text_id".to_string(), Value::from(text_id));
        song.entry.insert(
            "stream_name_id".to_string(),
            Value::String(format!("0x{stream_name_id:08x}")),
        );
    }
    log_message(
        options,
        &format!("  {} songs, bitrate={} CBR", songs.len(), options.bitrate),
    );
    let build_dir = out.join("build").join(&station.folder);
    fs::create_dir_all(&build_dir)?;
    let batch_path = build_dir.join("meta.json");
    write_batch(&batch_path, station, &songs)?;
    let metas = meta::load(&batch_path)?;

    let awc_dir = awc_root.join(&station.folder);
    fs::create_dir_all(&awc_dir)?;
    let mut tasks: Vec<EncodeTask> = Vec::new();
    for (offset, song) in songs.iter().enumerate() {
        let meta = meta::get(&metas, &song.leaf)?.clone();
        let awc_path = awc_dir.join(format!("{}.awc", song.leaf));
        let _ = offset;
        let filename = song
            .audio
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| format!("{}.awc", song.leaf));
        tasks.push(EncodeTask {
            leaf: song.leaf.clone(),
            station_folder: station.folder.clone(),
            filename,
            audio: song.audio.clone(),
            meta,
            awc_path,
            meta_missing: song.meta_path.is_none(),
            source_duration_s: song.source_duration_s,
        });
    }

    let cpu_count = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1);
    let jobs = if options.jobs > 0 {
        options.jobs
    } else {
        cpu_count.min(16)
    };
    let jobs = jobs.max(1).min(tasks.len().max(1));
    if jobs > 1 {
        log_message(options, &format!("  {jobs} parallel encodes"));
    }
    let results: Vec<Result<(f64, usize, Vec<String>)>> = if jobs == 1 {
        tasks
            .iter()
            .enumerate()
            .map(|(index, task)| {
                emit_encode_song(
                    options,
                    task,
                    "active",
                    Some("encoding AWC".to_string()),
                    index + 1,
                    tasks.len(),
                );
                let result = encode_song(task, options);
                emit_encode_result(options, task, &result, index + 1, tasks.len());
                result
            })
            .collect()
    } else {
        let next = AtomicUsize::new(0);
        let completed: Mutex<Vec<(usize, Result<(f64, usize, Vec<String>)>)>> =
            Mutex::new(Vec::new());
        std::thread::scope(|scope| {
            for _ in 0..jobs {
                scope.spawn(|| {
                    loop {
                        let index = next.fetch_add(1, Ordering::SeqCst);
                        if index >= tasks.len() {
                            break;
                        }
                        let task = &tasks[index];
                        emit_encode_song(
                            options,
                            task,
                            "active",
                            Some("encoding AWC".to_string()),
                            index + 1,
                            tasks.len(),
                        );
                        let result = encode_song(task, options);
                        emit_encode_result(options, task, &result, index + 1, tasks.len());
                        completed.lock().unwrap().push((index, result));
                    }
                });
            }
        });
        let mut ordered = completed.into_inner().unwrap();
        ordered.sort_by_key(|(index, _)| *index);
        ordered.into_iter().map(|(_, result)| result).collect()
    };

    let mut local_warnings = Vec::new();
    for (result_index, result) in results.into_iter().enumerate() {
        let (duration, size, task_warnings) = result?;
        let index = result_index + 1;
        let song_count = songs.len();
        let task = &tasks[result_index];
        let song = &mut songs[result_index];
        song.encoded_duration_s = Some(duration);
        song.entry.insert(
            "duration_ms".to_string(),
            Value::from(py_round(duration * 1000.0) as i64),
        );
        song.awc_path = Some(task.awc_path.clone());
        song.title = Some(task.meta.title.clone());
        song.artist = Some(task.meta.artists.join(", "));
        song.bpm = task.meta.bpm;
        song.text_id = task.meta.text_id;
        song.stream_name_id = task.meta.stream_name_id;
        song.entry.insert(
            "text_id".to_string(),
            task.meta.text_id.map(Value::from).unwrap_or(Value::Null),
        );
        let Some(stream_name_id) = task.meta.stream_name_id else {
            bail!("{}: missing stream_name_id", song.leaf);
        };
        song.entry.insert(
            "stream_name_id".to_string(),
            Value::String(format!("0x{stream_name_id:08x}")),
        );
        local_warnings.extend(task_warnings);
        log_message(
            options,
            &format!(
                "  [{index}/{song_count}] {} -> {:.2}s, {:.2} MiB",
                song.leaf,
                duration,
                size as f64 / 1024.0 / 1024.0
            ),
        );
    }

    write_batch(&batch_path, station, &songs)?;

    log_message(options, "  validating");
    for song in songs.iter_mut() {
        let path = song
            .awc_path
            .as_ref()
            .ok_or_else(|| anyhow!("{}: missing AWC path", song.leaf))?;
        let expected = song
            .encoded_duration_s
            .ok_or_else(|| anyhow!("{}: missing encoded duration", song.leaf))?;
        let (info, warnings) = validate_song(
            path,
            &song.leaf,
            expected,
            !options.no_decode,
            decode_warned,
        )?;
        song.info = Some(info);
        local_warnings.extend(warnings);
    }
    Ok(StationResult {
        station: station.clone(),
        songs,
        batch_path,
        awc_dir,
        warnings: local_warnings,
    })
}

pub fn find_title_executable(folder: &Path) -> Option<PathBuf> {
    if !folder.is_dir() {
        return None;
    }
    let mut candidates = Vec::new();
    let entries = fs::read_dir(folder).ok()?;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_file()
            && path
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|ext| ext == "exe")
        {
            candidates.push(path);
        }
    }
    candidates
        .into_iter()
        .max_by_key(|path| fs::metadata(path).map(|meta| meta.len()).unwrap_or(0))
}

fn manifest_int(value: Option<&Value>, key: &str, default: i64) -> Result<i64> {
    match value.and_then(|v| v.get(key)) {
        None => Ok(default),
        Some(v) => int_value(v),
    }
}

fn manifest_int_required(value: &Value, key: &str) -> Result<i64> {
    let v = value.get(key).ok_or_else(|| anyhow!("missing `{key}`"))?;
    int_value(v)
}

fn parse_hash_value(value: &Value, what: &str) -> Result<u32> {
    let parsed = match value {
        Value::String(s) => parse_int_base0(s),
        other => int_value(other),
    }
    .map_err(|_| anyhow!("bad {what} {}", py_repr(value)))?;
    Ok(parsed as u32)
}

pub fn verify_native_resources(
    stock86: &[u8],
    stock166: &[u8],
    custom86: &[u8],
    custom166: &[u8],
    manifest: &Value,
) -> Result<Value> {
    let s86 = Resource::parse(stock86)?;
    let c86 = Resource::parse(custom86)?;
    let s166 = Family166::parse(stock166)?;
    let c166 = Family166::parse(custom166)?;
    let songs = manifest
        .get("songs")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let stations = manifest
        .get("stations")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let manifest_count = match manifest.get("count") {
        None => -1,
        Some(value) => int_value(value)?,
    };
    if songs.len() as i64 != manifest_count {
        bail!(
            "native manifest count {} != {} songs",
            manifest.get("count").map(py_str).unwrap_or_default(),
            songs.len()
        );
    }
    if c86.rows.len() < s86.rows.len() || c86.rows[..s86.rows.len()] != s86.rows[..] {
        bail!("custom family-86 rows do not start with the stock rows");
    }
    if c86.data_region.get(..s86.data_size) != s86.data_region.get(..s86.data_size) {
        bail!("custom family-86 data does not start with the stock data");
    }
    if c166.rows.len() < s166.rows.len() || c166.rows[..s166.rows.len()] != s166.rows[..] {
        bail!("custom family-166 rows do not start with the stock rows");
    }
    let expected_pairs = s166.pairs.len() + 2 * songs.len();
    let expected_rows = s166.rows.len() + songs.len();
    let expected_locations = s166.locations.len() + 3 * songs.len();
    if c166.pairs.len() != expected_pairs {
        bail!(
            "custom family-166 has {} keys, expected {expected_pairs}",
            c166.pairs.len()
        );
    }
    if c166.rows.len() != expected_rows {
        bail!(
            "custom family-166 has {} rows, expected {expected_rows}",
            c166.rows.len()
        );
    }
    if c166.locations.len() != expected_locations {
        bail!(
            "custom family-166 has {} reference locations, expected {expected_locations}",
            c166.locations.len()
        );
    }

    let c86_pairs: HashMap<u32, usize> = c86.pairs.iter().copied().collect();
    let c166_pairs: HashMap<u32, usize> = c166.pairs.iter().copied().collect();
    if c86_pairs.len() != c86.pairs.len() {
        bail!("custom family-86 has duplicate record keys");
    }
    if c166_pairs.len() != c166.pairs.len() {
        bail!("custom family-166 has duplicate record keys");
    }
    let missing_stock_86 = s86
        .pairs
        .iter()
        .filter(|(key, _)| !c86_pairs.contains_key(key))
        .count();
    if missing_stock_86 > 0 {
        bail!("custom family-86 dropped {missing_stock_86} stock record keys");
    }
    for (key, offset) in &s166.pairs {
        if c166_pairs.get(key) != Some(offset) {
            let got = match c166_pairs.get(key) {
                Some(value) => value.to_string(),
                None => "None".to_string(),
            };
            bail!("custom family-166 changed stock key 0x{key:08x} (offset {offset} -> {got})");
        }
    }
    for (label, pairs) in [("family-86", &c86.pairs), ("family-166", &c166.pairs)] {
        let mut ordered = pairs.clone();
        ordered.sort_by_key(|item| (item.0 & 0xFF, item.0));
        if *pairs != ordered {
            bail!("custom {label} key table is not sorted by (key & 0xff, key)");
        }
    }

    let mut station_keys: BTreeSet<u32> = BTreeSet::new();
    for entry in &stations {
        let value = entry
            .get("station")
            .ok_or_else(|| anyhow!("native manifest station entry is missing station"))?;
        station_keys.insert(parse_hash_value(value, "station")?);
    }
    if station_keys.len() != stations.len() {
        bail!("native manifest has duplicate station entries");
    }
    let mut station_song_counts: HashMap<String, usize> = HashMap::new();
    for song in &songs {
        let owner = song
            .get("station")
            .map(py_str)
            .unwrap_or_else(|| "None".to_string());
        let mut members: Vec<String> = song
            .get("stations")
            .and_then(Value::as_array)
            .map(|items| items.iter().map(py_str).collect())
            .unwrap_or_default();
        if members.is_empty() {
            members.push(owner);
        } else if !members.iter().any(|item| item == &owner) {
            members.push(owner);
        }
        members.sort();
        members.dedup();
        for member in members {
            *station_song_counts.entry(member).or_insert(0) += 1;
        }
    }

    let mut station_summary: Vec<Value> = Vec::new();
    for entry in &stations {
        let station_value = entry
            .get("station")
            .ok_or_else(|| anyhow!("native manifest station entry is missing station"))?;
        let key = parse_hash_value(station_value, "station")?;
        let (_stock_at, stock_entries) = find_station(&s86, key)?;
        let (custom_at, custom_entries) = find_station(&c86, key)?;
        if custom_at % 4 != 0 {
            bail!(
                "station {}: custom metadata record offset 0x{custom_at:x} is not 4-byte aligned",
                entry["station"]
            );
        }
        let expected = station_song_counts
            .get(
                &entry["station"]
                    .as_str()
                    .map(|s| s.to_string())
                    .unwrap_or_else(|| py_str(&entry["station"])),
            )
            .copied()
            .unwrap_or(0) as i64;
        if custom_entries as i64 - stock_entries as i64 != expected {
            bail!(
                "station {}: custom entry count {} - stock {} != {expected} songs",
                entry["station"],
                custom_entries,
                stock_entries
            );
        }
        let row_count = manifest_int(entry.get("family86"), "row_count", 0)?;
        let data_len = manifest_int(entry.get("family86"), "data_len", 0)?;
        if row_count <= 0 || data_len <= 0 {
            bail!("station {}: empty native resource slice", entry["station"]);
        }
        let row_start = manifest_int(entry.get("family86"), "row_start", 0)?;
        let data_start = manifest_int(entry.get("family86"), "data_start", 0)?;
        if row_start < s86.rows.len() as i64
            || row_start + row_count > c86.rows.len() as i64
            || data_start < s86.data_size as i64
            || data_start + data_len > c86.data_size as i64
        {
            bail!(
                "station {}: native slice is out of bounds",
                entry["station"]
            );
        }
        station_summary.push(json!({
            "station": entry["station"],
            "stock_entries": stock_entries,
            "entries": custom_entries,
            "rows": row_count,
            "data_len": data_len,
        }));
    }

    for (song_index, song) in songs.iter().enumerate() {
        let name = song
            .get("name")
            .map(py_str)
            .unwrap_or_else(|| "?".to_string());
        let info = song
            .get("family86")
            .and_then(Value::as_object)
            .ok_or_else(|| anyhow!("{name}: missing family86 info"))?;
        let wrapper_row = match info.get("wrapper_row") {
            None => -1,
            Some(v) => int_value(v)?,
        };
        let bank_row = wrapper_row + 1;
        let slot_row = wrapper_row + 2;
        let provider_row = wrapper_row + 3;
        let kind7_rows: Vec<i64> = info
            .get("kind7_rows")
            .and_then(Value::as_array)
            .map(|rows| rows.iter().map(int_value).collect::<Result<Vec<_>>>())
            .transpose()?
            .unwrap_or_default();
        if wrapper_row < s86.rows.len() as i64 || provider_row >= c86.rows.len() as i64 {
            bail!("{name}: custom handle rows are out of range");
        }
        if wrapper_row < 0 {
            bail!("{name}: custom handle rows are out of range");
        }
        let handle = match info.get("handle") {
            Some(v) => match v {
                Value::String(s) => parse_int_base0(s)?,
                other => int_value(other)?,
            },
            None => 0,
        };
        if handle != (0x0020_0000u32 | wrapper_row as u32) as i64 {
            bail!("{name}: handle does not match wrapper row");
        }
        let w = wrapper_row as usize;
        let p = provider_row as usize;
        let got_flags: Vec<u32> = c86.rows[w..=p].iter().map(|(_, flags)| *flags).collect();
        if got_flags != vec![4, 4, 4, 2] {
            bail!("{name}: unexpected custom row flags {got_flags:?}");
        }
        let expected_kind7: Vec<i64> = (0..kind7_rows.len() as i64)
            .map(|i| provider_row + 1 + i)
            .collect();
        if kind7_rows != expected_kind7 {
            bail!("{name}: kind-7 rows are not contiguous after provider");
        }
        let kind7_end = (p + 1 + kind7_rows.len()).min(c86.rows.len());
        if c86.rows[p + 1..kind7_end]
            .iter()
            .any(|(_, flags)| *flags != 4)
        {
            bail!("{name}: kind-7 rows have unexpected flags");
        }

        let labels = [
            ("wrapper", wrapper_row, "wrapper_offset"),
            ("bank", bank_row, "bank_offset"),
            ("slot", slot_row, "slot_offset"),
        ];
        for (label, row, offset_key) in labels {
            let key = c86.rows[row as usize].0;
            let offset = manifest_int_required(&Value::Object(info.clone()), offset_key)?;
            if offset < s86.data_size as i64 || offset >= c86.data_size as i64 {
                bail!("{name}: {label} offset 0x{offset:x} is outside the custom tail");
            }
            if c86_pairs.get(&key) != Some(&(offset as usize)) {
                bail!("{name}: {label} key 0x{key:08x} index mismatch");
            }
        }
        let kind7_offsets: Vec<i64> = info
            .get("kind7_offsets")
            .and_then(Value::as_array)
            .map(|rows| rows.iter().map(int_value).collect::<Result<Vec<_>>>())
            .transpose()?
            .unwrap_or_default();
        for (i, (row, offset)) in kind7_rows.iter().zip(kind7_offsets.iter()).enumerate() {
            if *row < 0 || *row >= c86.rows.len() as i64 {
                bail!("{name}: kind-7 row {i} is out of range");
            }
            let key = c86.rows[*row as usize].0;
            if *offset < s86.data_size as i64 || *offset >= c86.data_size as i64 {
                bail!("{name}: kind-7 {i} offset 0x{offset:x} is outside the custom tail");
            }
            if c86_pairs.get(&key) != Some(&(*offset as usize)) {
                bail!("{name}: kind-7 {i} key 0x{key:08x} index mismatch");
            }
        }

        let info166 = song
            .get("family166")
            .and_then(Value::as_object)
            .ok_or_else(|| anyhow!("{name}: missing family166 info"))?;
        let provider_key = match info166.get("provider_key") {
            Some(Value::String(s)) => parse_int_base0(s)? as u32,
            Some(other) => int_value(other)? as u32,
            None => bail!("{name}: missing provider_key"),
        };
        let wave_key = match info166.get("wave_key") {
            Some(Value::String(s)) => parse_int_base0(s)? as u32,
            Some(other) => int_value(other)? as u32,
            None => bail!("{name}: missing wave_key"),
        };
        let provider_off =
            manifest_int_required(&Value::Object(info166.clone()), "provider_offset")?;
        let wave_off = manifest_int_required(&Value::Object(info166.clone()), "wave_offset")?;
        if provider_off < s166.size as i64
            || wave_off < s166.size as i64
            || wave_off + 21 > c166.size as i64
        {
            bail!("{name}: family-166 record is outside the custom tail");
        }
        if c166_pairs.get(&provider_key) != Some(&(provider_off as usize))
            || c166_pairs.get(&wave_key) != Some(&(wave_off as usize))
        {
            bail!("{name}: family-166 key index mismatch");
        }
        let duration = u32_at(custom166, 8 + provider_off as usize + 15)?;
        let song_duration = manifest_int_required(song, "duration_ms")?;
        if duration as i64 != song_duration {
            bail!("{name}: family-166 duration {duration} != {song_duration}");
        }
        let stream_name_id = u32_at(custom166, 8 + wave_off as usize + 2)?;
        let expected_name_id = 0x4000_0000u32 + song_index as u32;
        if stream_name_id != expected_name_id {
            bail!(
                "{name}: family-166 stream name id 0x{stream_name_id:08x} != expected 0x{expected_name_id:08x}"
            );
        }
        let wave_row = manifest_int_required(&Value::Object(info166.clone()), "wave_row")?;
        if wave_row < 0
            || wave_row >= c166.rows.len() as i64
            || c166.rows[wave_row as usize].0 != wave_key
        {
            bail!("{name}: family-166 wave row mismatch");
        }
        if c86.rows[p].0 != provider_key {
            bail!("{name}: family-86 provider key mismatch");
        }
    }

    Ok(json!({
        "songs": songs.len(),
        "stations": stations.len(),
        "family86_bytes": custom86.len(),
        "family166_bytes": custom166.len(),
        "family86_sha256": sha256_hex(custom86),
        "family166_sha256": sha256_hex(custom166),
        "family86_data_size": c86.data_size,
        "family86_stock_data_size": s86.data_size,
        "family86_rows": c86.rows.len(),
        "family86_stock_rows": s86.rows.len(),
        "family166_size": c166.size,
        "family166_stock_size": s166.size,
        "family166_rows": c166.rows.len(),
        "family166_stock_rows": s166.rows.len(),
        "family166_pairs": c166.pairs.len(),
        "family166_locations": c166.locations.len(),
        "custom_data_len": c86.data_size - s86.data_size,
        "custom_rows": c86.rows.len() - s86.rows.len(),
        "station_summary": station_summary,
    }))
}

fn copy_plugin(out: &Path, options: &BuildOptions) -> Result<Vec<String>> {
    let mut warnings = Vec::new();
    let plugin_dir = out.join("plugins");
    fs::create_dir_all(&plugin_dir)?;
    let plugin_display: PathBuf;
    if let Some(plugin) = &options.plugin {
        let plugin = expand_tilde(plugin);
        if !plugin.is_file() {
            bail!(
                "VISE plugin not found: {}. Run ./build.sh to create dist/ or pass --plugin FILE.",
                plugin.display()
            );
        }
        fs::copy(&plugin, plugin_dir.join("extended-radios.asi"))?;
        plugin_display = plugin;
    } else if crate::embedded_assets::HAS_EMBEDDED_PLUGIN
        && !crate::embedded_assets::EMBEDDED_PLUGIN.is_empty()
    {
        fs::write(
            plugin_dir.join("extended-radios.asi"),
            crate::embedded_assets::EMBEDDED_PLUGIN,
        )?;
        plugin_display = PathBuf::from("<embedded>");
    } else {
        bail!(
            "VISE plugin not found: embedded plugin is unavailable. Run ./build.sh to create dist/ or pass --plugin FILE."
        );
    }

    let explicit_ini = options.ini.as_ref().map(|p| expand_tilde(p));
    if let Some(ini) = explicit_ini {
        if ini.is_file() {
            fs::copy(&ini, plugin_dir.join("extended-radios.ini"))?;
        } else {
            warnings.push(format!(
                "plugin INI not found next to {}; using built-in defaults",
                plugin_display.display()
            ));
        }
        return Ok(warnings);
    }
    if options.plugin.is_some() {
        let sibling = plugin_display.with_file_name("extended-radios.ini");
        if sibling.is_file() {
            fs::copy(&sibling, plugin_dir.join("extended-radios.ini"))?;
            return Ok(warnings);
        }
    }
    if crate::embedded_assets::HAS_EMBEDDED_INI {
        fs::write(
            plugin_dir.join("extended-radios.ini"),
            crate::embedded_assets::EMBEDDED_INI,
        )?;
    } else {
        warnings.push(format!(
            "plugin INI not found next to {}; using built-in defaults",
            plugin_display.display()
        ));
    }
    Ok(warnings)
}

fn format_generated() -> String {
    chrono::Local::now().format("%Y-%m-%dT%H:%M:%S").to_string()
}

fn truncate_chars(text: &str, limit: usize) -> String {
    text.chars().take(limit).collect()
}

fn write_report(
    out: &Path,
    target: &Path,
    bitrate: u32,
    stations: &[StationResult],
    station_native: &[Value],
    native_summary: &Value,
    warnings: &[String],
) -> Result<()> {
    let mut lines = vec![
        "Extended Radios bundle report".to_string(),
        format!("generated: {}", format_generated()),
        format!("input: {}", path_text(&target)),
        format!("stations: {}", stations.len()),
        format!("bitrate: {bitrate} bps hard CBR"),
        format!(
            "native family-86: {} bytes, {} rows (stock {}, +{})",
            native_summary["family86_bytes"],
            native_summary["family86_rows"],
            native_summary["family86_stock_rows"],
            native_summary["custom_rows"]
        ),
        format!(
            "native family-166: {} bytes, {} rows (stock {})",
            native_summary["family166_bytes"],
            native_summary["family166_rows"],
            native_summary["family166_stock_rows"]
        ),
        String::new(),
    ];
    let mut total_bytes: usize = 0;
    let mut total_seconds = 0.0f64;
    let mut total_songs = 0usize;
    for (station, native) in stations.iter().zip(station_native.iter()) {
        total_songs += station.songs.len();
        let native86 = native.get("family86");
        let row_count = native86
            .and_then(|v| v.get("row_count"))
            .and_then(Value::as_i64)
            .unwrap_or(0);
        let data_len = native86
            .and_then(|v| v.get("data_len"))
            .and_then(Value::as_i64)
            .unwrap_or(0);
        let stock_entries = native
            .get("stock_entries")
            .map(py_str)
            .unwrap_or_else(|| "?".to_string());
        let entries = native
            .get("entries")
            .map(py_str)
            .unwrap_or_else(|| "?".to_string());
        lines.push(format!(
            "== {} ({})  {}",
            station.station.name, station.station.folder, station.station.hash
        ));
        lines.push(format!("   namespace: {}", station.station.namespace));
        lines.push(format!(
            "   native:    {row_count} custom rows, {data_len} data bytes, station entries {stock_entries} -> {entries}"
        ));
        lines.push(String::new());
        lines.push(format!(
            "{:<24} {:<24} {:<22} {:>5} {:>8} {:>6} {:>9} {:>6}",
            "leaf", "title", "artist", "bpm", "dur", "blocks", "bytes", "beats"
        ));
        lines.push("-".repeat(118));
        for song in &station.songs {
            let Some(info) = &song.info else {
                continue;
            };
            let duration = info
                .duration_s
                .unwrap_or(info.samples as f64 / 2.0 / info.rate as f64);
            total_bytes += info.bytes;
            total_seconds += duration;
            let title = match &song.title {
                Some(title) if !title.is_empty() => title.clone(),
                _ => song.leaf.clone(),
            };
            let artist = match &song.artist {
                Some(artist) if !artist.is_empty() => artist.clone(),
                _ => "Unknown".to_string(),
            };
            let bpm = match song.bpm {
                Some(bpm) if bpm != 0.0 => format!("{bpm:.1}"),
                _ => "?".to_string(),
            };
            lines.push(format!(
                "{:<24} {:<24} {:<22} {:>5} {:>8.2} {:>6} {:>9} {:>6}",
                truncate_chars(&song.leaf, 24),
                truncate_chars(&title, 24),
                truncate_chars(&artist, 22),
                bpm,
                duration,
                info.blocks,
                info.bytes,
                info.markers.get("BEAT").copied().unwrap_or(0)
            ));
        }
        lines.push(String::new());
    }
    lines.push(format!("total songs: {total_songs}"));
    lines.push(format!("total audio: {:.2} h", total_seconds / 3600.0));
    lines.push(format!(
        "total AWC: {:.1} MiB",
        total_bytes as f64 / 1024.0 / 1024.0
    ));
    lines.push(format!("bundle dir: {}", path_text(out)));
    if !warnings.is_empty() {
        lines.push(String::new());
        lines.push("warnings:".to_string());
        for warning in warnings {
            lines.push(format!("- {warning}"));
        }
    }
    fs::write(out.join("report.txt"), lines.join("\n") + "\n")?;

    let station_lines = stations
        .iter()
        .zip(station_native.iter())
        .map(|(station, native)| {
            let count = native
                .get("count")
                .and_then(Value::as_u64)
                .unwrap_or(station.songs.len() as u64);
            format!(
                "  {}: {} ({}), {} songs",
                station.station.name,
                station.station.folder,
                station.station.hash,
                count
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    let readme = format!(
        r#"Extended Radios generated bundle (VISE plugin)

Copy the contents of this folder into the game runner folder (the folder with
`larp.exe` or `vodka.exe`, etc. that has `plugins/` and `mods/`):

  plugins/extended-radios.asi
  plugins/extended-radios.ini
  plugins/extended-radios/family86.bin
  plugins/extended-radios/family166.bin
  plugins/extended-radios/index.bin
  plugins/extended-radios/manifest.json
  plugins/extended-radios/banks/<leaf>.awc

Stations:
{station_lines}

Songs: {total_songs}
Profile: {bitrate} bps hard CBR (all lengths)

The plugin serves the complete patched family-86/166 resources at the RPF
decoded read seam so the title builds its own native tables, pools, providers
and durations. It redirects only custom AWC opens to the loose files and
registers song/artist labels through VISE text_set. Stock songs remain. Tune to
any listed station after loading a save. See report.txt for per-song details.
"#
    );
    fs::write(out.join("README.txt"), readme)?;
    Ok(())
}

fn station_matches(station: &StationDesc, selector: &str) -> bool {
    let selector = selector.trim();
    if selector.is_empty() {
        return false;
    }
    let lower = selector.to_lowercase();
    if station.folder.to_lowercase() == lower
        || station.hash.to_lowercase() == lower
        || station.name.to_lowercase() == lower
    {
        return true;
    }
    let selector_slug = station_slug(selector);
    !selector_slug.is_empty()
        && (station_slug(&station.folder) == selector_slug
            || station_slug(&station.name) == selector_slug)
}

#[derive(Debug, Clone)]
pub struct BuildOutcome {
    pub out_dir: PathBuf,
    pub bundle_dir: PathBuf,
    pub manifest: Value,
    pub native_summary: Value,
    pub warnings: Vec<String>,
    pub station_count: usize,
    pub song_count: usize,
}

/// Build a complete bundle from an already-prepared music tree.
pub fn build_bundle_from_prepared(
    target_dir: &Path,
    out_dir: &Path,
    options: &BuildOptions,
) -> Result<BuildOutcome> {
    let mut options = options.clone();
    let target = absolute_resolved(target_dir)?;
    let out = absolute_resolved(out_dir)?;
    if !target.is_dir() {
        bail!("target folder not found: {}", target.display());
    }
    if out == target || out.starts_with(&target) {
        bail!("--out must be outside the input folder");
    }
    if !(1..=192_000).contains(&options.bitrate) {
        bail!("--bitrate must be between 1 and 192000");
    }
    if let Some(station) = &options.station {
        if !station.is_empty() {
            let parsed = parse_int_base0(station).map_err(|_| {
                anyhow!("bad --station {}", py_repr(&Value::String(station.clone())))
            })?;
            options.station = Some(format!("0x{:08x}", parsed as u32));
        }
    }

    let awc_root = match &options.awc_dir {
        Some(path) => absolute_resolved(path)?,
        None => target.clone(),
    };
    fs::create_dir_all(&awc_root)?;

    let mut stock86_path = options.family86.clone().map(|p| expand_tilde(&p));
    let mut stock166_path = options.family166.clone().map(|p| expand_tilde(&p));
    if let Some(stock_dir) = &options.stock_dir {
        let stock_dir = expand_tilde(stock_dir);
        if stock86_path.is_none() {
            stock86_path = Some(stock_dir.join("family86.bin"));
        }
        if stock166_path.is_none() {
            stock166_path = Some(stock_dir.join("family166.bin"));
        }
    }
    let Some(stock86_path) = stock86_path else {
        bail!(
            "stock resources are not decoded. Pass --stock-dir DIR (with decoded family86.bin and family166.bin), --family86 FILE and --family166 FILE."
        );
    };
    let Some(stock166_path) = stock166_path else {
        bail!(
            "stock resources are not decoded. Pass --stock-dir DIR (with decoded family86.bin and family166.bin), --family86 FILE and --family166 FILE."
        );
    };
    if !stock86_path.is_file() {
        bail!("missing decoded stock resource: {}", stock86_path.display());
    }
    if !stock166_path.is_file() {
        bail!(
            "missing decoded stock resource: {}",
            stock166_path.display()
        );
    }
    let stock86_bytes = fs::read(&stock86_path)?;
    let stock166_bytes = fs::read(&stock166_path)?;
    let stock86_resource = Resource::parse(&stock86_bytes)?;

    let mut reserved_leaves: HashSet<String> = HashSet::new();
    reserved_leaves.insert("song".to_string());
    for (key, offset, length) in stock86_resource.kind_records(12) {
        if length >= 108 && u32_at(&stock86_resource.data, offset + 8)? == key {
            reserved_leaves.insert(sanitize_leaf(&bank_name(&stock86_resource, offset, length)));
        }
    }

    let (mut stations, _flat) = discover_stations(&target, &options)?;
    let source_memberships = load_prepared_sources(&target)?;
    if !source_memberships.is_empty() {
        let station_map = load_station_map(options.station_map.as_deref())?;
        let known_folders: HashSet<String> = stations
            .iter()
            .map(|station| station.folder.clone())
            .collect();
        let mut extra_folders: Vec<String> = source_memberships
            .values()
            .flat_map(|folders| folders.iter().cloned())
            .filter(|folder| !known_folders.contains(folder))
            .collect();
        extra_folders.sort();
        extra_folders.dedup();
        let mut known_hashes: HashMap<String, String> = stations
            .iter()
            .map(|station| (station.hash.clone(), station.folder.clone()))
            .collect();
        for folder in extra_folders {
            let station = resolve_station(
                &folder,
                &target.join(&folder),
                &options,
                &station_map,
                false,
            )?;
            if let Some(other) = known_hashes.get(&station.hash) {
                bail!("{} and {} both map to {}", folder, other, station.hash);
            }
            if station.kind == "talk" && !options.allow_talk {
                log_message(
                    &options,
                    &format!("  skip {folder}: talk station; its music group is not 0xB2"),
                );
                continue;
            }
            known_hashes.insert(station.hash.clone(), folder.clone());
            stations.push(station);
        }
    }
    if !options.target_stations.is_empty() {
        for selector in &options.target_stations {
            if !stations
                .iter()
                .any(|station| station_matches(station, selector))
            {
                bail!("target station not found: {selector}");
            }
        }
        stations.retain(|station| {
            options
                .target_stations
                .iter()
                .any(|selector| station_matches(station, selector))
        });
    }
    log_message(
        &options,
        &format!("[1/6] scanning {} station folders", stations.len()),
    );

    let build = out.join("build");
    let bundle = out.join("plugins").join(BUNDLE_DIR);
    let legacy_bundle = out.join("mods").join(BUNDLE_DIR);
    if legacy_bundle != bundle && legacy_bundle.is_dir() {
        fs::remove_dir_all(&legacy_bundle)?;
    }
    fs::create_dir_all(&bundle)?;
    for child in fs::read_dir(&bundle)?.collect::<std::result::Result<Vec<_>, _>>()? {
        let path = child.path();
        if path.is_dir() {
            fs::remove_dir_all(&path)?;
        } else {
            fs::remove_file(&path)?;
        }
    }
    fs::create_dir_all(&build)?;

    let mut warnings: Vec<String> = Vec::new();
    if options.bitrate != DEFAULT_BITRATE {
        warnings.push(format!(
            "non-default bitrate {}; 120000 CBR is the validated loose-AWC profile",
            options.bitrate
        ));
    }

    let mut used_leaves: HashSet<String> = HashSet::new();
    let mut station_results: Vec<StationResult> = Vec::new();
    let mut global_song_index: i64 = 0;
    let mut decode_warned = false;
    log_message(&options, "[2/6] encoding AWCs and preparing metadata");
    for station in &stations {
        let result = build_station(
            station,
            &target,
            &out,
            &awc_root,
            &options,
            &mut used_leaves,
            Some(&reserved_leaves),
            global_song_index,
            &mut decode_warned,
        )
        .map_err(|err| anyhow!("{}: {err}", station.folder))?;
        global_song_index += result.songs.len() as i64;
        station_results.push(result);
        warnings.extend(station_results.last().unwrap().warnings.clone());
    }

    log_message(
        &options,
        "[3/6] building combined family-86/166 native resources",
    );
    let native_build_dir = build.join("native");
    fs::create_dir_all(&native_build_dir)?;
    let mut batches = Vec::new();
    for result in &station_results {
        let station_hash = parse_int_base0(&result.station.hash).map_err(|_| {
            anyhow!(
                "bad station hash {} for {}",
                result.station.hash,
                result.station.folder
            )
        })? as u32;
        let meta_songs = if result.songs.is_empty() {
            Some(SongMap::new())
        } else {
            Some(meta::load(&result.batch_path)?)
        };
        batches.push(Batch {
            station: station_hash,
            group: DEFAULT_GROUP,
            provider: DEFAULT_PROVIDER,
            folder: result.station.folder.clone(),
            name: result.station.name.clone(),
            namespace: result.station.namespace.clone(),
            meta_path: if result.songs.is_empty() {
                None
            } else {
                Some(result.batch_path.clone())
            },
            meta_songs,
            count: None,
            start: 1,
            duration_ms: 215_500,
            songs: Vec::new(),
        });
    }
    let mut hash_by_folder: HashMap<String, u32> = HashMap::new();
    for result in &station_results {
        if let Ok(hash) = parse_int_base0(&result.station.hash) {
            hash_by_folder.insert(result.station.folder.clone(), hash as u32);
        }
    }
    let mut members_by_leaf: HashMap<String, Vec<u32>> = HashMap::new();
    for result in &station_results {
        for song in &result.songs {
            let Some(filename) = song
                .audio
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
            else {
                continue;
            };
            let Some(folders) = source_memberships.get(&filename) else {
                continue;
            };
            let members: Vec<u32> = folders
                .iter()
                .filter_map(|folder| hash_by_folder.get(folder).copied())
                .collect();
            if members.len() > 1 {
                members_by_leaf.insert(song.leaf.clone(), members);
            }
        }
    }
    let (custom86, custom166, mut combined_manifest) = build_combined_with_members(
        &stock86_bytes,
        &stock166_bytes,
        &batches,
        &members_by_leaf,
        !options.quiet,
    )?;
    fs::write(native_build_dir.join("family86_custom.bin"), &custom86)?;
    fs::write(native_build_dir.join("family166_custom.bin"), &custom166)?;
    fs::write(
        native_build_dir.join("manifest.json"),
        serde_json::to_string_pretty(&combined_manifest)? + "\n",
    )?;
    let native_summary = verify_native_resources(
        &stock86_bytes,
        &stock166_bytes,
        &custom86,
        &custom166,
        &combined_manifest,
    )?;
    log_message(
        &options,
        &format!(
            "  family-86: {} bytes, {} rows (+{} custom)",
            custom86.len(),
            native_summary["family86_rows"],
            native_summary["custom_rows"]
        ),
    );
    log_message(
        &options,
        &format!(
            "  family-166: {} bytes, {} rows, {} keys",
            custom166.len(),
            native_summary["family166_rows"],
            native_summary["family166_pairs"]
        ),
    );

    let mut station_native: Vec<Value> = Vec::new();
    let combined_station_entries: Vec<Value> = combined_manifest
        .get("stations")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let summary_entries: Vec<Value> = native_summary
        .get("station_summary")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut combined_songs_by_station: HashMap<String, usize> = HashMap::new();
    if let Some(songs) = combined_manifest.get("songs").and_then(Value::as_array) {
        for song in songs {
            let hash = song.get("station").map(py_str).unwrap_or_default();
            *combined_songs_by_station.entry(hash).or_insert(0) += 1;
        }
    }
    for result in &station_results {
        let native_station = combined_station_entries
            .iter()
            .find(|entry| {
                entry.get("station").map(py_str).as_deref() == Some(result.station.hash.as_str())
            })
            .ok_or_else(|| {
                anyhow!(
                    "{}: missing combined station {}",
                    result.station.folder,
                    result.station.hash
                )
            })?;
        let summary_entry = summary_entries
            .iter()
            .find(|entry| {
                entry.get("station").map(py_str).as_deref() == Some(result.station.hash.as_str())
            })
            .ok_or_else(|| {
                anyhow!(
                    "{}: missing native station summary {}",
                    result.station.folder,
                    result.station.hash
                )
            })?;
        let merged = merge_maps(
            native_station.as_object().unwrap_or(&Map::new()),
            summary_entry.as_object().unwrap_or(&Map::new()),
        );
        let _ = &combined_songs_by_station;
        station_native.push(Value::Object(merged));
    }

    log_message(&options, "[4/6] assembling bundle");
    let mut song_index_by_leaf: HashMap<String, usize> = HashMap::new();
    {
        let combined_songs = combined_manifest
            .get("songs")
            .and_then(Value::as_array)
            .ok_or_else(|| anyhow!("combined manifest is missing songs"))?;
        for (index, song) in combined_songs.iter().enumerate() {
            if let Some(name) = song.get("name").map(py_str) {
                song_index_by_leaf.insert(name, index);
            }
        }
    }
    let mut all_manifest_songs: Vec<Value> = Vec::new();
    let banks_out = bundle.join("banks");
    fs::create_dir_all(&banks_out)?;
    let mut copied_awc: HashSet<String> = HashSet::new();
    for result in &station_results {
        for song in &result.songs {
            let awc_path = song
                .awc_path
                .as_ref()
                .ok_or_else(|| anyhow!("{}: missing AWC path", song.leaf))?;
            let file_name = awc_path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| format!("{}.awc", song.leaf));
            if copied_awc.insert(file_name.clone()) {
                fs::copy(awc_path, banks_out.join(&file_name))?;
            }
        }
        for song in &result.songs {
            let index = *song_index_by_leaf
                .get(&song.leaf)
                .ok_or_else(|| anyhow!("{}: missing combined manifest song", song.leaf))?;
            let combined_songs = combined_manifest
                .get_mut("songs")
                .and_then(Value::as_array_mut)
                .ok_or_else(|| anyhow!("combined manifest songs are not an array"))?;
            let obj = combined_songs[index]
                .as_object_mut()
                .ok_or_else(|| anyhow!("combined manifest song is not an object"))?;
            if let Some(info) = &song.info {
                obj.insert("awc_info".to_string(), serde_json::to_value(info)?);
                if let Some(source) = song.entry.get("source") {
                    obj.insert("source".to_string(), source.clone());
                }
            }
            obj.insert(
                "station".to_string(),
                Value::String(result.station.hash.clone()),
            );
            obj.insert(
                "station_folder".to_string(),
                Value::String(result.station.folder.clone()),
            );
            all_manifest_songs.push(Value::Object(obj.clone()));
        }
    }

    let native_out = bundle.clone();
    fs::copy(
        native_build_dir.join("family86_custom.bin"),
        native_out.join("family86.bin"),
    )?;
    fs::copy(
        native_build_dir.join("family166_custom.bin"),
        native_out.join("family166.bin"),
    )?;
    let index_info = write_native_index(
        &native_out.join("index.bin"),
        &station_results,
        &combined_manifest,
        &stock86_resource,
        &native_summary,
    )?;
    let mut native_resource_summary = Map::new();
    if let Some(summary_obj) = native_summary.as_object() {
        for (key, value) in summary_obj {
            if key != "station_summary" {
                native_resource_summary.insert(key.clone(), value.clone());
            }
        }
    }
    let native_resource_summary = Value::Object(native_resource_summary);
    let native_manifest = json!({
        "version": 2,
        "count": combined_manifest
            .get("songs")
            .and_then(Value::as_array)
            .map(|songs| songs.len())
            .unwrap_or(0),
        "index": index_info,
        "family86": {
            "file": "family86.bin",
            "bytes": custom86.len(),
            "sha256": native_summary["family86_sha256"],
            "stock_bytes": stock86_bytes.len(),
            "stock_data_size": stock86_resource.data_size,
            "data_size": native_summary["family86_data_size"],
            "stock_rows": stock86_resource.rows.len(),
            "rows": native_summary["family86_rows"],
        },
        "family166": {
            "file": "family166.bin",
            "bytes": custom166.len(),
            "sha256": native_summary["family166_sha256"],
            "stock_bytes": stock166_bytes.len(),
            "stock_size": native_summary["family166_stock_size"],
            "size": native_summary["family166_size"],
            "stock_rows": native_summary["family166_stock_rows"],
            "rows": native_summary["family166_rows"],
            "keys": native_summary["family166_pairs"],
        },
        "stations": station_results
            .iter()
            .zip(station_native.iter())
            .map(|(station, native)| json!({
                "folder": station.station.folder,
                "name": station.station.name,
                "hash": station.station.hash,
                "namespace": station.station.namespace,
                "songs": native.get("count").cloned().unwrap_or_else(|| Value::from(station.songs.len())),
                "family86": native.get("family86").cloned().unwrap_or(Value::Null),
                "family166": native.get("family166").cloned().unwrap_or(Value::Null),
                "stock_station_entries": native.get("stock_entries").cloned().unwrap_or(Value::Null),
                "station_entries": native.get("entries").cloned().unwrap_or(Value::Null),
            }))
            .collect::<Vec<_>>(),
        "songs": combined_manifest.get("songs").cloned().unwrap_or(Value::Array(Vec::new())),
    });
    fs::write(
        native_out.join("manifest.json"),
        serde_json::to_string_pretty(&native_manifest)? + "\n",
    )?;
    log_message(
        &options,
        &format!(
            "  native resources: {} + {} bytes ({} custom songs)",
            custom86.len(),
            custom166.len(),
            combined_manifest
                .get("songs")
                .and_then(Value::as_array)
                .map(|songs| songs.len())
                .unwrap_or(0)
        ),
    );

    log_message(&options, "[5/6] writing bundle files");
    let runtime_warnings = copy_plugin(&out, &options)?;
    warnings.extend(runtime_warnings);
    let manifest_out = json!({
        "stations": station_results
            .iter()
            .zip(station_native.iter())
            .map(|(station, native)| json!({
                "folder": station.station.folder,
                "name": station.station.name,
                "hash": station.station.hash,
                "namespace": station.station.namespace,
                "songs": native.get("count").cloned().unwrap_or_else(|| Value::from(station.songs.len())),
                "native": native,
            }))
            .collect::<Vec<_>>(),
        "songs": all_manifest_songs,
        "native": native_resource_summary,
        "build": {
            "generated": format_generated(),
            "target": path_text(&target),
            "bitrate": options.bitrate,
            "stations": station_results.len(),
            "songs": all_manifest_songs.len(),
            "custom_rows": native_summary["custom_rows"],
            "native_family86_bytes": custom86.len(),
            "native_family166_bytes": custom166.len(),
            "warnings": warnings,
        },
    });
    fs::write(
        out.join("manifest.json"),
        serde_json::to_string_pretty(&manifest_out)? + "\n",
    )?;
    write_report(
        &out,
        &target,
        options.bitrate,
        &station_results,
        &station_native,
        &native_summary,
        &warnings,
    )?;

    if !options.keep_build && build.is_dir() {
        let _ = fs::remove_dir_all(&build);
    }

    log_message(&options, "[6/6] done");
    log_message(&options, &format!("  bundle: {}", out.display()));
    log_message(&options, &format!("  stations: {}", station_results.len()));
    log_message(&options, &format!("  songs:  {}", all_manifest_songs.len()));
    let total_bytes: usize = station_results
        .iter()
        .flat_map(|station| station.songs.iter())
        .filter_map(|song| song.info.as_ref())
        .map(|info| info.bytes)
        .sum();
    log_message(
        &options,
        &format!("  AWC:    {:.1} MiB", total_bytes as f64 / 1024.0 / 1024.0),
    );
    if warnings.is_empty() {
        log_message(&options, "  warnings: none");
    } else {
        log_message(
            &options,
            &format!("  warnings: {} (see report.txt)", warnings.len()),
        );
        for warning in warnings.iter().take(8) {
            log_message(&options, &format!("    - {warning}"));
        }
    }

    Ok(BuildOutcome {
        out_dir: out,
        bundle_dir: bundle,
        manifest: manifest_out,
        native_summary,
        warnings,
        station_count: station_results.len(),
        song_count: all_manifest_songs.len(),
    })
}
