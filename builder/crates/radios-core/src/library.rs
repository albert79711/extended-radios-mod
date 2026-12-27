//! User music library scanning, import, assignment, sidecar editing, and safe
//! removal.
//!
//! Songs live directly under `<library_root>` as loose audio files with
//! per-song `<filename>.meta.json` sidecars (legacy `.meta` names still read).
//! Station membership is stored separately in `<data_dir>/library.json`, so one
//! song can belong to several stations. Supported suffixes match the
//! prepare/build tools: `.mp3`, `.flac`, `.wav`, `.ogg`, `.opus`, `.m4a`, `.aac`.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Component, Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

use crate::analysis::MINIMAL_META_GENERATOR;
use crate::catalog::{self, CatalogStation};
use crate::config::{BuilderConfig, DataPaths};
use crate::meta::SongMeta;
use crate::native::bundle::{
    BuildOptions, load_station_map, resolve_station, sanitize_leaf, station_slug,
};
use crate::prepare::AUDIO_SUFFIXES;
use crate::sidecar;
use crate::stock::cache::stock_cache_dir;
use crate::stock::verify::{
    NativeStockReport, ProvenanceStatus, StationVerification, VerificationRow,
};

pub const LIBRARY_FORMAT: &str = "extended-radios.library-snapshot/2";
pub const ASSIGNMENTS_FORMAT: &str = "extended-radios.library-assignments/1";
pub const STATION_VIEW_FORMAT: &str = "extended-radios.station-view/1";
pub const STOCK_SHARING_FORMAT: &str = "extended-radios.stock-sharing/1";
pub const INSTALL_STATE_PATH: [&str; 2] = ["install", "state.json"];

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AssignmentsFile {
    format: String,
    songs: BTreeMap<String, Vec<String>>,
}

/// Path of the app-owned station assignment store for a library.
pub fn assignments_path(data_dir: &Path) -> PathBuf {
    data_dir.join("library.json")
}

fn normalize_song_key(key: &str) -> String {
    let mut replaced = key.replace('\\', "/");
    // Strip Windows extended-length prefixes returned by canonicalize().
    if let Some(rest) = replaced.strip_prefix("//?/UNC/") {
        replaced = format!("//{rest}");
    } else if let Some(rest) = replaced
        .strip_prefix("//?/")
        .or_else(|| replaced.strip_prefix("/??/"))
    {
        replaced = rest.to_string();
    }
    if replaced.starts_with('/') {
        replaced
    } else {
        replaced.trim_start_matches('/').to_string()
    }
}

pub fn is_reference_key(key: &str) -> bool {
    let path = Path::new(key);
    path.is_absolute()
}

pub fn prepared_storage_name(filename: &str, leaf: &str) -> String {
    let extension = Path::new(filename)
        .extension()
        .map(|value| value.to_string_lossy().into_owned())
        .filter(|value| !value.is_empty());
    match extension {
        Some(ext) => format!("{leaf}.{ext}"),
        None => leaf.to_string(),
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileFingerprint {
    pub size: u64,
    pub modified_ns: Option<u64>,
    pub hash: String,
}

fn fingerprints_path(data_dir: &Path) -> PathBuf {
    data_dir.join("library-fingerprints.json")
}

fn load_fingerprints(data_dir: &Path) -> BTreeMap<String, FileFingerprint> {
    let path = fingerprints_path(data_dir);
    let Ok(raw) = fs::read_to_string(path) else {
        return BTreeMap::new();
    };
    let Ok(value) = serde_json::from_str::<Value>(&raw) else {
        return BTreeMap::new();
    };
    let Some(songs) = value.get("fingerprints").and_then(Value::as_object) else {
        return BTreeMap::new();
    };
    let mut out = BTreeMap::new();
    for (key, value) in songs {
        if let Ok(fp) = serde_json::from_value::<FileFingerprint>(value.clone()) {
            out.insert(normalize_song_key(key), fp);
        }
    }
    out
}

fn save_fingerprints(
    data_dir: &Path,
    fingerprints: &BTreeMap<String, FileFingerprint>,
) -> Result<()> {
    let path = fingerprints_path(data_dir);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let text = serde_json::to_string_pretty(&serde_json::json!({
        "format": "extended-radios.library-fingerprints/1",
        "fingerprints": fingerprints,
    }))? + "\n";
    fs::write(&path, text)
        .with_context(|| format!("cannot write fingerprints {}", path.display()))
}

/// Cheap sampled content fingerprint used to detect duplicate imports without
/// hashing the whole file. Files up to 192 KiB are hashed in full.
pub fn quick_content_fingerprint(path: &Path) -> Result<FileFingerprint> {
    const CHUNK: u64 = 64 * 1024;
    let metadata = fs::metadata(path)
        .with_context(|| format!("cannot stat {}", path.display()))?;
    let size = metadata.len();
    let mut file = File::open(path).with_context(|| format!("cannot open {}", path.display()))?;
    let mut hasher = Sha256::new();
    hasher.update(size.to_le_bytes());
    if size <= CHUNK * 3 {
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)?;
        hasher.update(&bytes);
    } else {
        let middle = (size / 2).saturating_sub(CHUNK / 2);
        for offset in [0, middle, size - CHUNK] {
            file.seek(SeekFrom::Start(offset))?;
            let mut buffer = vec![0u8; CHUNK as usize];
            file.read_exact(&mut buffer)?;
            hasher.update(&buffer);
        }
    }
    Ok(FileFingerprint {
        size,
        modified_ns: modified_ns(&metadata),
        hash: hex::encode(hasher.finalize()),
    })
}

fn cached_fingerprint(
    key: &str,
    path: &Path,
    cache: &mut BTreeMap<String, FileFingerprint>,
) -> Result<(FileFingerprint, bool)> {
    let metadata = fs::metadata(path)
        .with_context(|| format!("cannot stat {}", path.display()))?;
    let size = metadata.len();
    let modified = modified_ns(&metadata);
    if let Some(existing) = cache.get(key) {
        if existing.size == size && existing.modified_ns == modified {
            return Ok((existing.clone(), false));
        }
    }
    let fingerprint = FileFingerprint {
        size,
        modified_ns: modified,
        hash: quick_content_fingerprint(path)?.hash,
    };
    cache.insert(normalize_song_key(key), fingerprint.clone());
    Ok((fingerprint, true))
}

fn normalize_station_list(stations: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for raw in stations {
        let value = raw.trim();
        if value.is_empty() {
            continue;
        }
        if !out.iter().any(|item| item == value) {
            out.push(value.to_string());
        }
    }
    out
}

/// Load the song-to-station assignments stored under `<data_dir>/library.json`.
pub fn load_library_assignments(data_dir: &Path) -> Result<BTreeMap<String, Vec<String>>> {
    let path = assignments_path(data_dir);
    if !path.is_file() {
        return Ok(BTreeMap::new());
    }
    let raw = fs::read_to_string(&path)
        .with_context(|| format!("cannot read assignments {}", path.display()))?;
    let value: Value = serde_json::from_str(&raw)
        .map_err(|err| anyhow!("cannot parse assignments {}: {err}", path.display()))?;
    let Some(songs) = value.get("songs").and_then(Value::as_object) else {
        return Ok(BTreeMap::new());
    };
    let mut out = BTreeMap::new();
    for (key, raw_stations) in songs {
        let Some(items) = raw_stations.as_array() else {
            continue;
        };
        let stations: Vec<String> = normalize_station_list(
            &items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect::<Vec<_>>(),
        );
        out.insert(normalize_song_key(key), stations);
    }
    Ok(out)
}

pub fn save_library_assignments(
    data_dir: &Path,
    songs: &BTreeMap<String, Vec<String>>,
) -> Result<()> {
    let path = assignments_path(data_dir);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("cannot create assignments folder {}", parent.display()))?;
    }
    let mut normalized = BTreeMap::new();
    for (key, stations) in songs {
        normalized.insert(normalize_song_key(key), normalize_station_list(stations));
    }
    let file = AssignmentsFile {
        format: ASSIGNMENTS_FORMAT.to_string(),
        songs: normalized,
    };
    let text = serde_json::to_string_pretty(&file)? + "\n";
    fs::write(&path, text)
        .with_context(|| format!("cannot write assignments {}", path.display()))
}

/// Read the assignment list for one song relative path.
pub fn station_assignments_for(
    data_dir: &Path,
    relative_path: &str,
) -> Result<Vec<String>> {
    let map = load_library_assignments(data_dir)?;
    Ok(map
        .get(&normalize_song_key(relative_path))
        .cloned()
        .unwrap_or_default())
}

fn lower_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().to_lowercase())
        .unwrap_or_default()
}

pub fn audio_suffix(path: &Path) -> Option<String> {
    path.extension()
        .map(|ext| format!(".{}", ext.to_string_lossy().to_lowercase()))
}

pub fn is_supported_audio(path: &Path) -> bool {
    audio_suffix(path)
        .map(|suffix| AUDIO_SUFFIXES.contains(&suffix.as_str()))
        .unwrap_or(false)
}

fn relative_unix(path: &Path, base: &Path) -> String {
    path.strip_prefix(base)
        .unwrap_or(path)
        .components()
        .filter_map(|component| match component {
            Component::Normal(value) => Some(value.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("/")
}

fn folder_title(folder: &str) -> String {
    folder
        .replace('_', " ")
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

fn modified_ns(metadata: &fs::Metadata) -> Option<u64> {
    metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|duration| duration.as_nanos() as u64)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SongStatus {
    New,
    NeedsAnalysis,
    Prepared,
    Built,
    Installed,
    Error,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SidecarMeta {
    pub path: String,
    pub valid: bool,
    pub error: Option<String>,
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub duration_ms: Option<i64>,
    pub duration_s: Option<f64>,
    pub bpm: Option<f64>,
    pub has_analysis: bool,
    pub minimal: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LibrarySong {
    pub relative_path: String,
    /// Assigned station folders. A song can be shared by multiple stations.
    pub stations: Vec<String>,
    pub filename: String,
    pub leaf: String,
    pub size: u64,
    pub modified_ns: Option<u64>,
    pub sidecar_path: Option<String>,
    pub sidecar: Option<SidecarMeta>,
    pub title: Option<String>,
    pub artist: Option<String>,
    pub duration_ms: Option<i64>,
    pub status: SongStatus,
    pub status_detail: Option<String>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StationSummary {
    pub folder: String,
    pub name: String,
    pub kind: String,
    pub hash: Option<String>,
    pub namespace: Option<String>,
    pub recognized: bool,
    pub warnings: Vec<String>,
}

impl StationSummary {
    fn unknown(folder: &str, warning: String) -> Self {
        StationSummary {
            folder: folder.to_string(),
            name: folder_title(folder),
            kind: "unknown".to_string(),
            hash: None,
            namespace: None,
            recognized: false,
            warnings: vec![warning],
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LibraryStation {
    pub folder: String,
    pub name: String,
    pub kind: String,
    pub hash: Option<String>,
    pub namespace: Option<String>,
    pub recognized: bool,
    pub warnings: Vec<String>,
    pub songs: Vec<LibrarySong>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LibrarySnapshot {
    pub format: String,
    pub library_root: String,
    /// All loose songs in the library, independent of station assignment.
    pub songs: Vec<LibrarySong>,
    /// Stations that currently have at least one assigned song.
    pub stations: Vec<LibraryStation>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StockRowView {
    pub title: String,
    pub artist: String,
    pub source: Option<String>,
    pub awc: Option<String>,
    pub duration_s: Option<f64>,
    pub provenance: ProvenanceStatus,
    pub provenance_label: String,
    pub status: String,
    pub slot_hash: Option<String>,
    pub slot_key: Option<String>,
    pub awc_name_hash: Option<String>,
    pub entry_hash: Option<String>,
    pub bank_name: Option<String>,
    pub native_name: Option<String>,
    pub in_station_members: bool,
    pub match_basis: Vec<String>,
    pub note: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StationViewCounts {
    pub stock_rows: usize,
    pub native_slot_verified: usize,
    pub native_member: usize,
    pub public_credit: usize,
    pub catalog_only: usize,
    pub native_unknown: usize,
    pub custom_rows: usize,
    pub custom_new: usize,
    pub custom_needs_analysis: usize,
    pub custom_prepared: usize,
    pub custom_built: usize,
    pub custom_installed: usize,
    pub custom_error: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StationView {
    pub format: String,
    pub station: StationSummary,
    pub stock_verified: bool,
    pub stock_note: Option<String>,
    pub stock_rows: Vec<StockRowView>,
    pub custom_rows: Vec<LibrarySong>,
    pub counts: StationViewCounts,
}

pub fn provenance_label(status: ProvenanceStatus) -> &'static str {
    match status {
        ProvenanceStatus::NativeSlotVerified => "Native slot verified",
        ProvenanceStatus::NativeMember => "Native member",
        ProvenanceStatus::PublicCredit => "Public credit",
        ProvenanceStatus::CatalogOnly => "Catalog only",
        ProvenanceStatus::NativeUnknown => "Unknown native",
    }
}

fn parse_sidecar(path: &Path, audio: &Path) -> SidecarMeta {
    let raw_path = path.to_string_lossy().into_owned();
    let invalid = |message: String| SidecarMeta {
        path: raw_path.clone(),
        valid: false,
        error: Some(message),
        title: None,
        artist: None,
        album: None,
        duration_ms: None,
        duration_s: None,
        bpm: None,
        has_analysis: false,
        minimal: false,
    };
    let raw = match fs::read_to_string(path) {
        Ok(raw) => raw,
        Err(err) => return invalid(format!("cannot read sidecar: {err}")),
    };
    let value: Value = match serde_json::from_str(&raw) {
        Ok(value) => value,
        Err(err) => return invalid(format!("invalid sidecar JSON: {err}")),
    };
    let Some(obj) = value.as_object() else {
        return invalid("sidecar must contain a JSON object".to_string());
    };
    let string_field = |key: &str| -> Option<String> {
        match obj.get(key) {
            Some(Value::String(text)) if !text.trim().is_empty() => Some(text.clone()),
            Some(Value::Array(items)) if key == "artist" || key == "artists" => {
                let joined = items
                    .iter()
                    .filter_map(|item| item.as_str())
                    .collect::<Vec<_>>()
                    .join(", ");
                (!joined.trim().is_empty()).then_some(joined)
            }
            _ => None,
        }
    };
    let title = string_field("title").or_else(|| {
        audio
            .file_stem()
            .map(|stem| stem.to_string_lossy().replace('_', " "))
            .filter(|text| !text.trim().is_empty())
    });
    let artist = string_field("artist").or_else(|| string_field("artists"));
    let album = string_field("album");
    let duration_ms = obj.get("duration_ms").and_then(Value::as_f64).map(|v| v.round() as i64).or_else(|| {
        obj.get("duration_s")
            .and_then(Value::as_f64)
            .map(|v| (v * 1000.0).round() as i64)
    });
    let duration_s = duration_ms.map(|ms| ms as f64 / 1000.0).or_else(|| {
        obj.get("duration_s").and_then(Value::as_f64)
    });
    let markers = obj.get("markers").and_then(Value::as_object);
    let bpm = obj
        .get("bpm")
        .and_then(Value::as_f64)
        .or_else(|| markers.and_then(|m| m.get("bpm")).and_then(Value::as_f64));
    let minimal = obj
        .get("generator")
        .and_then(Value::as_str)
        .map(|generator| generator == MINIMAL_META_GENERATOR)
        .unwrap_or(false);
    let has_markers = markers.is_some_and(|m| {
        m.get("beat_sections")
            .and_then(Value::as_array)
            .is_some_and(|sections| !sections.is_empty())
            || m.get("beats")
                .and_then(Value::as_array)
                .is_some_and(|beats| !beats.is_empty())
            || m.get("bpm").and_then(Value::as_f64).is_some_and(|v| v > 0.0)
    });
    let has_analysis = !minimal
        && (has_markers
            || obj
                .get("analysis")
                .and_then(Value::as_object)
                .is_some_and(|analysis| {
                    analysis
                        .get("bpm_candidates")
                        .and_then(Value::as_array)
                        .is_some_and(|items| !items.is_empty())
                        || analysis
                            .get("beats_tracked")
                            .and_then(Value::as_u64)
                            .is_some_and(|beats| beats > 0)
                }));
    SidecarMeta {
        path: raw_path,
        valid: true,
        error: None,
        title,
        artist,
        album,
        duration_ms,
        duration_s,
        bpm,
        has_analysis,
        minimal,
    }
}

fn find_sidecar(audio: &Path) -> Option<PathBuf> {
    sidecar::find(audio)
}

#[derive(Debug, Default)]
struct LastBuildInfo {
    success: bool,
    out_dir: Option<String>,
    songs: BTreeMap<String, (Option<u64>, Option<u64>, BTreeSet<String>)>,
}

fn load_last_build(data_dir: &Path) -> Option<LastBuildInfo> {
    let path = data_dir.join("work").join("last_build.json");
    let raw = fs::read_to_string(path).ok()?;
    let value: Value = serde_json::from_str(&raw).ok()?;
    let success = value
        .get("success")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let out_dir = value
        .get("outDir")
        .or_else(|| value.get("out_dir"))
        .and_then(Value::as_str)
        .map(str::to_string);
    let mut songs: BTreeMap<String, (Option<u64>, Option<u64>, BTreeSet<String>)> = BTreeMap::new();
    if let Some(entries) = value.get("songs").and_then(Value::as_array) {
        for entry in entries {
            let Some(obj) = entry.as_object() else {
                continue;
            };
            let rel = obj
                .get("relativePath")
                .or_else(|| obj.get("relative_path"))
                .or_else(|| obj.get("source"))
                .and_then(Value::as_str);
            let Some(rel) = rel else {
                continue;
            };
            let rel = rel.replace('\\', "/");
            let size = obj
                .get("size")
                .or_else(|| obj.get("sourceSize"))
                .and_then(Value::as_u64);
            let modified = obj
                .get("modifiedNs")
                .or_else(|| obj.get("modified_ns"))
                .and_then(Value::as_u64);
            let station = obj
                .get("stationFolder")
                .or_else(|| obj.get("station_folder"))
                .and_then(Value::as_str)
                .map(str::to_string);
            let entry = songs
                .entry(rel)
                .or_insert_with(|| (size, modified, BTreeSet::new()));
            entry.0 = size;
            entry.1 = modified;
            if let Some(station) = station {
                entry.2.insert(station);
            }
        }
    }
    Some(LastBuildInfo {
        success,
        out_dir,
        songs,
    })
}

fn installed_bundle_dir(data_dir: &Path) -> Option<String> {
    let path = data_dir.join(INSTALL_STATE_PATH[0]).join(INSTALL_STATE_PATH[1]);
    let raw = fs::read_to_string(path).ok()?;
    let value: Value = serde_json::from_str(&raw).ok()?;
    value
        .get("bundleDir")
        .or_else(|| value.get("bundle_dir"))
        .and_then(Value::as_str)
        .map(str::to_string)
}

impl LastBuildInfo {
    fn is_built(
        &self,
        relative_path: &str,
        size: u64,
        modified_ns: Option<u64>,
        stations: &[String],
    ) -> bool {
        if !self.success || stations.is_empty() {
            return false;
        }
        let Some((entry_size, entry_modified, entry_stations)) = self.songs.get(relative_path)
        else {
            return false;
        };
        if let Some(entry_size) = entry_size {
            if *entry_size != size {
                return false;
            }
        }
        if let (Some(entry_modified), Some(modified_ns)) = (entry_modified, modified_ns) {
            if *entry_modified != modified_ns {
                return false;
            }
        }
        let assigned: BTreeSet<&str> = stations
            .iter()
            .map(String::as_str)
            .filter(|value| !value.trim().is_empty())
            .collect();
        assigned == entry_stations.iter().map(String::as_str).collect()
    }
}

fn prepared_song_path(data_dir: &Path, relative_path: &str) -> PathBuf {
    data_dir.join("work").join("prepared").join(relative_path)
}

fn derive_status(
    data_dir: Option<&Path>,
    relative_path: &str,
    prepared_name: &str,
    size: u64,
    modified_ns: Option<u64>,
    stations: &[String],
    sidecar: Option<&SidecarMeta>,
) -> (SongStatus, Option<String>) {
    if let Some(sidecar) = sidecar {
        if !sidecar.valid {
            return (
                SongStatus::Error,
                sidecar.error.clone().or_else(|| Some("invalid sidecar".to_string())),
            );
        }
    }
    let data = match data_dir {
        Some(data) => data,
        None => {
            return match sidecar {
                None => (SongStatus::New, None),
                Some(sc) if sc.minimal || !sc.has_analysis => (
                    SongStatus::NeedsAnalysis,
                    Some("sidecar has no analysis markers".to_string()),
                ),
                Some(_) => (SongStatus::Prepared, None),
            };
        }
    };
    let last = load_last_build(data);
    if let Some(last) = last.as_ref() {
        if last.is_built(relative_path, size, modified_ns, stations) {
            let installed_bundle = installed_bundle_dir(data);
            if let (Some(bundle), Some(installed)) =
                (last.out_dir.as_ref(), installed_bundle.as_ref())
            {
                if same_path_text(bundle, installed) {
                    return (SongStatus::Installed, None);
                }
            }
            return (SongStatus::Built, None);
        }
    }
    let has_prepared = prepared_song_path(data, prepared_name).is_file();
    match sidecar {
        None => {
            if has_prepared {
                (SongStatus::Prepared, Some("prepared audio exists without sidecar".to_string()))
            } else {
                (SongStatus::New, None)
            }
        }
        Some(sc) if sc.minimal || !sc.has_analysis => (
            SongStatus::NeedsAnalysis,
            Some("sidecar is minimal or missing analysis markers".to_string()),
        ),
        Some(_) => (SongStatus::Prepared, None),
    }
}

fn same_path_text(a: &str, b: &str) -> bool {
    let normalize = |text: &str| {
        let path = Path::new(text);
        fs::canonicalize(path)
            .unwrap_or_else(|_| path.to_path_buf())
            .to_string_lossy()
            .replace('\\', "/")
            .trim_end_matches('/')
            .to_string()
    };
    normalize(a) == normalize(b)
}

fn station_warnings(station: &StationSummary) -> Vec<String> {
    let mut warnings = station.warnings.clone();
    if station.kind == "talk" {
        warnings.push(
            "talk station: its music group is not 0xB2; the builder rejects it unless explicitly allowed"
                .to_string(),
        );
    } else if station.kind == "premixed" {
        warnings.push(
            "premixed station: custom songs play and rotate normally. Its native pool is one long premixed bank, so with many customs it is rarely reached; when reached, it plays through until the game resets radio use (idle timeout or save load).".to_string(),
        );
    }
    warnings
}

/// Resolve a station folder, display name, or hash from the embedded catalog.
pub fn resolve_catalog_station(query: &str) -> Result<StationSummary> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        bail!("station name or folder must not be empty");
    }
    let catalog = catalog::embedded();
    let station = catalog
        .by_folder(trimmed)
        .or_else(|| catalog.by_name(trimmed))
        .or_else(|| catalog.by_hash(trimmed))
        .ok_or_else(|| {
            anyhow!(
                "unknown station {trimmed:?}; select a station from the application list"
            )
        })?;
    Ok(catalog_station_summary(station))
}

/// Resolve a station for library operations. The returned path is the library
/// root because songs are stored loose; station ownership is in assignments.
pub fn resolve_library_station(
    library_root: &Path,
    query: &str,
) -> Result<(PathBuf, StationSummary)> {
    let summary = resolve_catalog_station(query)?;
    Ok((library_root.to_path_buf(), summary))
}

fn move_path(source: &Path, destination: &Path) -> Result<()> {
    if let Some(parent) = destination.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("cannot create directory {}", parent.display()))?;
    }
    if fs::rename(source, destination).is_ok() {
        return Ok(());
    }
    fs::copy(source, destination)
        .with_context(|| format!("cannot copy {} to {}", source.display(), destination.display()))?;
    fs::remove_file(source).with_context(|| format!("cannot remove {}", source.display()))
}

/// Move audio and sidecars from the old `<root>/<station>/<file>` layout to
/// the flat library root and record the station assignment.
fn migrate_legacy_layout(
    root: &Path,
    data_dir: &Path,
    assignments: &mut BTreeMap<String, Vec<String>>,
) -> Result<usize> {
    let map = load_station_map(None)?;
    let options = BuildOptions::default();
    let mut directories: Vec<(String, PathBuf)> = Vec::new();
    for entry in fs::read_dir(root)
        .with_context(|| format!("cannot read library root {}", root.display()))?
        .flatten()
    {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        let mut has_audio = false;
        if let Ok(children) = fs::read_dir(&path) {
            for child in children.flatten() {
                if child.path().is_file() && is_supported_audio(&child.path()) {
                    has_audio = true;
                    break;
                }
            }
        }
        if has_audio {
            directories.push((name, path));
        }
    }
    directories.sort_by(|a, b| a.0.to_lowercase().cmp(&b.0.to_lowercase()));

    let mut moved_total = 0usize;
    let mut changed = false;
    for (folder, dir) in directories {
        let Ok(desc) = resolve_station(&folder, &dir, &options, &map, false) else {
            continue;
        };
        let station_folder = desc.folder.clone();
        let mut audio_files: Vec<PathBuf> = Vec::new();
        for entry in fs::read_dir(&dir)?.flatten() {
            let path = entry.path();
            if path.is_file() && is_supported_audio(&path) {
                audio_files.push(path);
            }
        }
        audio_files.sort_by(|a, b| lower_name(a).cmp(&lower_name(b)));
        let mut moved_here = 0usize;
        for audio in audio_files {
            let filename = audio
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default();
            let old_sidecars: Vec<PathBuf> = sidecar::candidates(&audio)
                .into_iter()
                .filter(|path| path.is_file())
                .collect();
            let (destination, _renamed) = unique_destination(root, &filename);
            move_path(&audio, &destination)?;
            if let Some(first) = old_sidecars.first() {
                let bytes = fs::read(first)
                    .with_context(|| format!("cannot read sidecar {}", first.display()))?;
                let target = sidecar::canonical(&destination);
                fs::write(&target, bytes)
                    .with_context(|| format!("cannot write sidecar {}", target.display()))?;
                for old in &old_sidecars {
                    let _ = fs::remove_file(old);
                }
            }
            let key = relative_unix(&destination, root);
            let entry = assignments.entry(key).or_default();
            if !entry.iter().any(|item| item == &station_folder) {
                entry.push(station_folder.clone());
            }
            moved_here += 1;
            moved_total += 1;
            changed = true;
        }
        if moved_here > 0 {
            // Remove the old station folder when it is empty.
            let _ = fs::remove_dir(&dir);
        }
    }
    if changed {
        save_library_assignments(data_dir, assignments)?;
    }
    Ok(moved_total)
}

/// Scan a library root without status data. Assignments are read from the
/// optional data directory.
pub fn scan_library(library_root: &Path) -> Result<LibrarySnapshot> {
    scan_library_with_data(library_root, None)
}

/// Scan a flat library root, optionally using `<data>/library.json`,
/// `<data>/work`, and `<data>/install` state for assignments and statuses.
/// Existing legacy station folders are migrated once on first scan.
pub fn scan_library_with_data(
    library_root: &Path,
    data_dir: Option<&Path>,
) -> Result<LibrarySnapshot> {
    if !library_root.is_dir() {
        bail!("library root not found: {}", library_root.display());
    }
    let root = fs::canonicalize(library_root).unwrap_or_else(|_| library_root.to_path_buf());
    let assignments = match data_dir {
        Some(data_dir) => {
            let mut assignments = load_library_assignments(data_dir)?;
            migrate_legacy_layout(&root, data_dir, &mut assignments)?;
            assignments
        }
        None => BTreeMap::new(),
    };

    let mut audio_files: Vec<(String, PathBuf)> = Vec::new();
    for entry in fs::read_dir(&root)
        .with_context(|| format!("cannot read library root {}", root.display()))?
        .flatten()
    {
        let path = entry.path();
        if path.is_file() && is_supported_audio(&path) {
            let key = relative_unix(&path, &root);
            audio_files.push((key, path));
        }
    }
    // Reference imports keep their source audio outside the library root; the
    // assignment store records their absolute paths.
    for key in assignments.keys() {
        if !is_reference_key(key) {
            continue;
        }
        let path = PathBuf::from(key);
        if path.is_file()
            && is_supported_audio(&path)
            && !audio_files.iter().any(|(existing, _)| existing == key)
        {
            audio_files.push((key.clone(), path));
        }
    }
    audio_files.sort_by(|a, b| {
        lower_name(&a.1)
            .cmp(&lower_name(&b.1))
            .then_with(|| a.0.cmp(&b.0))
    });

    let mut taken: HashSet<String> = HashSet::new();
    let mut songs: Vec<LibrarySong> = Vec::new();
    for (relative_path, audio) in audio_files {
        let filename = audio
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        let stem = audio
            .file_stem()
            .map(|stem| stem.to_string_lossy().into_owned())
            .unwrap_or_default();
        let mut leaf = sanitize_leaf(&stem);
        if taken.contains(&leaf) {
            let base = leaf.clone();
            leaf = format!("{base}_custom");
            let mut n = 2usize;
            while taken.contains(&leaf) {
                leaf = format!("{base}_custom_{n}");
                n += 1;
            }
        }
        taken.insert(leaf.clone());
        let metadata =
            fs::metadata(&audio).with_context(|| format!("cannot stat {}", audio.display()))?;
        let size = metadata.len();
        let modified = modified_ns(&metadata);
        let prepared_name = prepared_storage_name(&filename, &leaf);
        let stations = assignments
            .get(&relative_path)
            .cloned()
            .unwrap_or_default();
        let sidecar_path = find_sidecar(&audio);
        let sidecar = sidecar_path
            .as_ref()
            .map(|path| parse_sidecar(path, &audio));
        let (status, status_detail) = derive_status(
            data_dir,
            &relative_path,
            &prepared_name,
            size,
            modified,
            &stations,
            sidecar.as_ref(),
        );
        let mut warnings = if sidecar.as_ref().is_some_and(|sc| sc.minimal) {
            vec!["minimal sidecar: analyzer markers are missing".to_string()]
        } else {
            Vec::new()
        };
        for station in &stations {
            if resolve_catalog_station(station).is_err() {
                warnings.push(format!("assigned to unknown station folder {station:?}"));
            }
        }
        songs.push(LibrarySong {
            relative_path,
            stations,
            filename,
            leaf,
            size,
            modified_ns: modified,
            sidecar_path: sidecar_path.map(|p| p.to_string_lossy().into_owned()),
            title: sidecar.as_ref().and_then(|sc| sc.title.clone()),
            artist: sidecar.as_ref().and_then(|sc| sc.artist.clone()),
            duration_ms: sidecar.as_ref().and_then(|sc| sc.duration_ms),
            sidecar,
            status,
            status_detail,
            warnings,
        });
    }

    let mut by_station: BTreeMap<String, Vec<LibrarySong>> = BTreeMap::new();
    for song in &songs {
        for station in &song.stations {
            by_station
                .entry(station.clone())
                .or_default()
                .push(song.clone());
        }
    }
    let mut stations = Vec::new();
    for (folder, station_songs) in by_station {
        let summary = resolve_catalog_station(&folder).unwrap_or_else(|_| {
            StationSummary::unknown(&folder, format!("unknown station folder {folder:?}"))
        });
        stations.push(LibraryStation {
            folder: summary.folder,
            name: summary.name,
            kind: summary.kind,
            hash: summary.hash,
            namespace: summary.namespace,
            recognized: summary.recognized,
            warnings: summary.warnings,
            songs: station_songs,
        });
    }
    Ok(LibrarySnapshot {
        format: LIBRARY_FORMAT.to_string(),
        library_root: root.to_string_lossy().into_owned(),
        songs,
        stations,
    })
}

/// Load the cached stock verification report if present (without validating
/// it against current stock files; the stock module owns refresh logic).
pub fn load_cached_stock_report(data_dir: &Path) -> Result<Option<NativeStockReport>> {
    let path = stock_cache_dir(data_dir)
        .join(crate::stock::cache::VERIFICATION_NAME);
    if !path.is_file() {
        return Ok(None);
    }
    let raw = match fs::read_to_string(&path) {
        Ok(raw) => raw,
        Err(_) => return Ok(None),
    };
    match serde_json::from_str::<NativeStockReport>(&raw) {
        Ok(report) if report.format == crate::stock::verify::REPORT_FORMAT => Ok(Some(report)),
        _ => Ok(None),
    }
}

fn catalog_station_summary(station: &CatalogStation) -> StationSummary {
    let folder = station
        .folder
        .clone()
        .unwrap_or_else(|| station_slug(&station.name));
    let mut summary = StationSummary {
        folder,
        name: station.name.clone(),
        kind: station.kind.clone(),
        hash: station.hash.clone(),
        namespace: station.namespace.clone(),
        recognized: true,
        warnings: Vec::new(),
    };
    summary.warnings = station_warnings(&summary);
    summary
}

fn report_station<'a>(
    report: &'a NativeStockReport,
    folder_slug: &str,
    hash: Option<&str>,
    name: &str,
) -> Option<&'a StationVerification> {
    if let Some(hash) = hash {
        if let Some(station) = report
            .stations
            .iter()
            .find(|station| {
                station
                    .station_hash
                    .as_deref()
                    .is_some_and(|value| value.eq_ignore_ascii_case(hash))
            })
        {
            return Some(station);
        }
    }
    report.stations.iter().find(|station| {
        station
            .station_folder
            .as_deref()
            .map(station_slug)
            .is_some_and(|slug| slug == folder_slug)
            || station_slug(&station.station_name) == folder_slug
            || station.station_name.eq_ignore_ascii_case(name)
    })
}

fn native_unknown_title(row: &VerificationRow) -> String {
    if let Some(name) = row.native_name.as_deref().filter(|value| !value.trim().is_empty()) {
        return name.to_string();
    }
    if let Some(awc) = row.awc.as_deref().filter(|value| !value.trim().is_empty()) {
        let stem = awc.strip_suffix(".awc").unwrap_or(awc);
        if !stem.trim().is_empty() {
            return stem.to_string();
        }
    }
    if let Some(bank) = row.bank_name.as_deref().filter(|value| !value.trim().is_empty()) {
        return bank.to_string();
    }
    "Unnamed native segment".to_string()
}

fn stock_row_from_verification(row: &VerificationRow) -> StockRowView {
    let fallback_title = if row.status == ProvenanceStatus::NativeUnknown {
        native_unknown_title(row)
    } else {
        "Unknown".to_string()
    };
    StockRowView {
        title: row
            .title
            .clone()
            .unwrap_or(fallback_title),
        artist: row
            .artist
            .clone()
            .unwrap_or_else(|| "Unknown".to_string()),
        source: row.source.clone(),
        awc: row.awc.clone(),
        duration_s: row.duration_s.or_else(|| {
            row.duration_ms.map(|ms| ms as f64 / 1000.0)
        }),
        provenance: row.status,
        provenance_label: provenance_label(row.status).to_string(),
        status: row.status.as_str().to_string(),
        slot_hash: row.catalog_slot_hash.clone(),
        slot_key: row
            .matched_slot_key
            .or(row.slot_key)
            .map(|key| format!("0x{key:08x}")),
        awc_name_hash: row.awc_name_hash.clone().or_else(|| {
            row.channel_hash.map(|hash| format!("0x{hash:08x}"))
        }),
        entry_hash: row.catalog_entry_hash.clone(),
        bank_name: row.bank_name.clone(),
        native_name: row.native_name.clone(),
        in_station_members: row.in_station_members,
        match_basis: row.match_basis.clone(),
        note: row.note.clone(),
    }
}

fn stock_row_from_catalog(song: &crate::catalog::CatalogSong) -> StockRowView {
    StockRowView {
        title: song.title.clone(),
        artist: song.artist.clone(),
        source: (!song.source.is_empty()).then(|| song.source.clone()),
        awc: song.awc.clone(),
        duration_s: song.duration_s,
        provenance: ProvenanceStatus::CatalogOnly,
        provenance_label: provenance_label(ProvenanceStatus::CatalogOnly).to_string(),
        status: ProvenanceStatus::CatalogOnly.as_str().to_string(),
        slot_hash: song.slot_hash.clone(),
        slot_key: song.slot_hash.clone(),
        awc_name_hash: song.awc_name_hash.clone(),
        entry_hash: song.entry_hash.clone(),
        bank_name: song.native_name.clone(),
        native_name: song.native_name.clone(),
        in_station_members: song.in_station_members,
        match_basis: Vec::new(),
        note: Some("catalog metadata only (stock resources not verified)".to_string()),
    }
}

fn stock_row_rank(row: &StockRowView) -> u8 {
    match row.provenance {
        ProvenanceStatus::NativeSlotVerified => 5,
        ProvenanceStatus::NativeMember => 4,
        ProvenanceStatus::PublicCredit => 3,
        ProvenanceStatus::CatalogOnly => 2,
        ProvenanceStatus::NativeUnknown => 1,
    }
}

fn stock_row_identity(row: &StockRowView) -> Option<String> {
    if let Some(slot) = row.slot_hash.as_deref().filter(|value| !value.trim().is_empty()) {
        return Some(format!("slot:{}", slot.to_ascii_lowercase()));
    }
    if let Some(awc) = row.awc.as_deref().filter(|value| !value.trim().is_empty()) {
        return Some(format!("awc:{}", awc.to_ascii_lowercase()));
    }
    row.native_name
        .as_deref()
        .filter(|value| !value.trim().is_empty())
        .map(|name| format!("name:{}", name.to_ascii_lowercase()))
}

/// Collapse credit/artist variants for the same native recording while
/// keeping the strongest verification row.
fn dedupe_stock_rows(rows: Vec<StockRowView>) -> Vec<StockRowView> {
    let mut out: Vec<StockRowView> = Vec::new();
    let mut positions: std::collections::HashMap<String, usize> =
        std::collections::HashMap::new();
    for row in rows {
        let Some(identity) = stock_row_identity(&row) else {
            out.push(row);
            continue;
        };
        if let Some(&position) = positions.get(&identity) {
            if stock_row_rank(&row) > stock_row_rank(&out[position]) {
                out[position] = row;
            }
        } else {
            positions.insert(identity, out.len());
            out.push(row);
        }
    }
    out
}

/// Combine catalog stock rows, an optional verification report and library
/// custom rows into a UI-friendly station view.
pub fn build_station_view(
    query: &str,
    report: Option<&NativeStockReport>,
    snapshot: Option<&LibrarySnapshot>,
) -> Result<StationView> {
    let catalog = catalog::embedded();
    let catalog_station = catalog
        .by_folder(query)
        .or_else(|| catalog.by_name(query))
        .or_else(|| catalog.by_hash(query));
    let snapshot_station = snapshot.and_then(|snap| {
        let slug = station_slug(query);
        snap.stations.iter().find(|station| {
            station.folder.eq_ignore_ascii_case(query)
                || station.name.eq_ignore_ascii_case(query)
                || station_slug(&station.folder) == slug
                || station_slug(&station.name) == slug
                || station
                    .hash
                    .as_deref()
                    .is_some_and(|hash| hash.eq_ignore_ascii_case(query))
        })
    });
    let default_folder = catalog_station
        .map(|station| {
            station
                .folder
                .clone()
                .unwrap_or_else(|| station_slug(&station.name))
        })
        .or_else(|| snapshot_station.map(|station| station.folder.clone()))
        .or_else(|| {
            let slug = station_slug(query);
            (!slug.is_empty()).then_some(slug)
        })
        .ok_or_else(|| anyhow!("unknown station {query:?}"))?;

    let summary = snapshot_station
        .map(|station| StationSummary {
            folder: station.folder.clone(),
            name: station.name.clone(),
            kind: station.kind.clone(),
            hash: station.hash.clone(),
            namespace: station.namespace.clone(),
            recognized: station.recognized,
            warnings: station.warnings.clone(),
        })
        .or_else(|| catalog_station.map(catalog_station_summary))
        .unwrap_or_else(|| StationSummary::unknown(&default_folder, "unknown station".to_string()));
    let folder_slug = station_slug(&summary.folder);
    let hash = summary.hash.as_deref();

    let mut stock_rows = Vec::new();
    let mut stock_verified = false;
    let mut stock_note = None;
    if let Some(report) = report {
        if let Some(reported) =
            report_station(report, &folder_slug, hash, &summary.name)
        {
            stock_verified = true;
            stock_rows = reported
                .rows
                .iter()
                .map(stock_row_from_verification)
                .collect();
        } else {
            stock_note = Some(
                "cached stock verification report does not include this station".to_string(),
            );
        }
    }
    if !stock_verified {
        if let Some(station) = catalog_station {
            stock_rows = station.songs.iter().map(stock_row_from_catalog).collect();
        } else if let Some(report) = report {
            if let Some(reported) =
                report_station(report, &folder_slug, hash, &summary.name)
            {
                stock_verified = true;
                stock_rows = reported
                    .rows
                    .iter()
                    .map(stock_row_from_verification)
                    .collect();
            }
        }
    }

    let stock_rows = dedupe_stock_rows(stock_rows);

    let custom_rows: Vec<LibrarySong> = snapshot_station
        .map(|station| station.songs.clone())
        .unwrap_or_default();

    let mut counts = StationViewCounts {
        stock_rows: stock_rows.len(),
        custom_rows: custom_rows.len(),
        ..Default::default()
    };
    for row in &stock_rows {
        match row.provenance {
            ProvenanceStatus::NativeSlotVerified => counts.native_slot_verified += 1,
            ProvenanceStatus::NativeMember => counts.native_member += 1,
            ProvenanceStatus::PublicCredit => counts.public_credit += 1,
            ProvenanceStatus::CatalogOnly => counts.catalog_only += 1,
            ProvenanceStatus::NativeUnknown => counts.native_unknown += 1,
        }
    }
    for song in &custom_rows {
        match song.status {
            SongStatus::New => counts.custom_new += 1,
            SongStatus::NeedsAnalysis => counts.custom_needs_analysis += 1,
            SongStatus::Prepared => counts.custom_prepared += 1,
            SongStatus::Built => counts.custom_built += 1,
            SongStatus::Installed => counts.custom_installed += 1,
            SongStatus::Error => counts.custom_error += 1,
        }
    }
    Ok(StationView {
        format: STATION_VIEW_FORMAT.to_string(),
        station: summary,
        stock_verified,
        stock_note,
        stock_rows,
        custom_rows,
        counts,
    })
}

pub fn build_station_view_with_cached_stock(
    query: &str,
    data_dir: &Path,
    snapshot: Option<&LibrarySnapshot>,
) -> Result<StationView> {
    let report = load_cached_stock_report(data_dir)?;
    build_station_view(query, report.as_ref(), snapshot)
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SharedStockStation {
    pub folder: String,
    pub name: String,
    pub kind: String,
    pub hash: Option<String>,
    pub known: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SharedStockSong {
    pub slot_key: String,
    pub title: String,
    pub artist: String,
    pub bank_name: Option<String>,
    pub awc: Option<String>,
    pub duration_ms: Option<u32>,
    pub provenance: Option<ProvenanceStatus>,
    pub provenance_label: String,
    pub named: bool,
    pub stations: Vec<SharedStockStation>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StockSharingView {
    pub format: String,
    pub verified: bool,
    pub generated_at: Option<String>,
    pub song_count: usize,
    pub named_count: usize,
    pub unnamed_count: usize,
    pub songs: Vec<SharedStockSong>,
}

struct SharedStockGroup {
    stations: BTreeMap<String, SharedStockStation>,
    title: Option<String>,
    artist: Option<String>,
    bank_name: Option<String>,
    awc: Option<String>,
    duration_ms: Option<u32>,
    provenance: Option<ProvenanceStatus>,
    provenance_rank: u8,
}

fn stock_provenance_rank(status: ProvenanceStatus) -> u8 {
    match status {
        ProvenanceStatus::NativeSlotVerified => 5,
        ProvenanceStatus::NativeMember => 4,
        ProvenanceStatus::PublicCredit => 3,
        ProvenanceStatus::CatalogOnly => 2,
        ProvenanceStatus::NativeUnknown => 1,
    }
}

/// Group cached stock verification records by native slot and return the
/// recordings that appear in more than one station pool.
pub fn build_stock_sharing(report: Option<&NativeStockReport>) -> StockSharingView {
    let Some(report) = report else {
        return StockSharingView {
            format: STOCK_SHARING_FORMAT.to_string(),
            verified: false,
            generated_at: None,
            song_count: 0,
            named_count: 0,
            unnamed_count: 0,
            songs: Vec::new(),
        };
    };
    let catalog = catalog::embedded();
    let mut groups: BTreeMap<u32, SharedStockGroup> = BTreeMap::new();
    for station in &report.stations {
        let hash_text = station
            .station_hash
            .as_deref()
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty())
            .or_else(|| {
                station
                    .station_name
                    .strip_prefix("Native station ")
                    .map(str::trim)
                    .filter(|value| value.starts_with("0x"))
                    .map(str::to_string)
            })
            .or_else(|| {
                station
                    .native_station_key
                    .map(|key| format!("0x{key:08x}"))
            });
        let catalog_match = hash_text
            .as_deref()
            .and_then(|value| catalog.by_hash(value))
            .or_else(|| {
                station
                    .station_folder
                    .as_deref()
                    .and_then(|value| catalog.by_folder(value))
            })
            .or_else(|| catalog.by_name(&station.station_name));
        let shared_station = match catalog_match {
            Some(catalog_station) => {
                let folder = catalog_station
                    .folder
                    .clone()
                    .unwrap_or_else(|| station_slug(&catalog_station.name));
                SharedStockStation {
                    folder,
                    name: catalog_station.name.clone(),
                    kind: catalog_station.kind.clone(),
                    hash: catalog_station.hash.clone().or_else(|| hash_text.clone()),
                    known: true,
                }
            }
            None => {
                let hash_key = hash_text
                    .as_deref()
                    .map(|value| {
                        value
                            .trim_start_matches("0x")
                            .trim_start_matches("0X")
                            .to_ascii_lowercase()
                    })
                    .filter(|value| !value.is_empty())
                    .unwrap_or_else(|| station_slug(&station.station_name));
                let name = match hash_text.as_deref() {
                    Some(hash) => format!("Hidden station {hash}"),
                    None => format!("Hidden station {}", station.station_name),
                };
                SharedStockStation {
                    folder: format!("hidden_{hash_key}"),
                    name,
                    kind: "hidden".to_string(),
                    hash: hash_text.clone(),
                    known: false,
                }
            }
        };
        let station_key = shared_station.folder.clone();
        for record in &station.native_records {
            let slot = record.slot_key;
            let group = groups.entry(slot).or_insert_with(|| SharedStockGroup {
                stations: BTreeMap::new(),
                title: None,
                artist: None,
                bank_name: None,
                awc: None,
                duration_ms: None,
                provenance: None,
                provenance_rank: 0,
            });
            group
                .stations
                .insert(station_key.clone(), shared_station.clone());
            if group.bank_name.is_none() {
                group.bank_name = record
                    .bank_name
                    .as_deref()
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
                    .map(str::to_string);
            }
            if group.awc.is_none() {
                group.awc = record.awc_leaf();
            }
            if group.duration_ms.is_none() {
                group.duration_ms = record.duration_ms;
            }
        }
        for row in &station.rows {
            let Some(slot) = row.slot_key else {
                continue;
            };
            let Some(group) = groups.get_mut(&slot) else {
                continue;
            };
            if let Some(title) = row.title.as_deref().map(str::trim).filter(|v| !v.is_empty()) {
                group.title = Some(title.to_string());
            }
            if let Some(artist) = row.artist.as_deref().map(str::trim).filter(|v| !v.is_empty()) {
                group.artist = Some(artist.to_string());
            }
            let rank = stock_provenance_rank(row.status);
            if rank > group.provenance_rank {
                group.provenance_rank = rank;
                group.provenance = Some(row.status);
            }
        }
    }

    let mut songs: Vec<SharedStockSong> = Vec::new();
    let mut unnamed_count = 0usize;
    for (slot, group) in groups {
        if group.stations.len() < 2 {
            continue;
        }
        let named = group.title.is_some() || group.bank_name.is_some();
        let title = group
            .title
            .clone()
            .or_else(|| {
                group
                    .bank_name
                    .as_deref()
                    .map(|value| value.replace('_', " "))
            })
            .unwrap_or_else(|| "Unnamed stock segment".to_string());
        let artist = group
            .artist
            .clone()
            .unwrap_or_else(|| "Unknown".to_string());
        let mut stations: Vec<SharedStockStation> = group.stations.into_values().collect();
        stations.sort_by(|a, b| {
            b.known
                .cmp(&a.known)
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        });
        if !named {
            unnamed_count += 1;
        }
        let provenance_label = group
            .provenance
            .map(provenance_label)
            .unwrap_or("Local stock record")
            .to_string();
        songs.push(SharedStockSong {
            slot_key: format!("0x{slot:08x}"),
            title,
            artist,
            bank_name: group.bank_name,
            awc: group.awc,
            duration_ms: group.duration_ms,
            provenance: group.provenance,
            provenance_label,
            named,
            stations,
        });
    }
    songs.sort_by(|a, b| {
        b.named
            .cmp(&a.named)
            .then_with(|| a.title.to_lowercase().cmp(&b.title.to_lowercase()))
            .then_with(|| a.slot_key.cmp(&b.slot_key))
    });
    let song_count = songs.len();
    let named_count = song_count.saturating_sub(unnamed_count);
    StockSharingView {
        format: STOCK_SHARING_FORMAT.to_string(),
        verified: true,
        generated_at: Some(report.generated_at.clone()),
        song_count,
        named_count,
        unnamed_count,
        songs,
    }
}

// ---------------------------------------------------------------------------
// Import
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default)]
pub struct ImportOptions {
    pub allow_talk: bool,
    /// Data directory for persisting station assignments in library.json.
    pub data_dir: Option<PathBuf>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportedFile {
    pub source: String,
    pub destination: String,
    pub relative_path: String,
    pub sidecar: Option<String>,
    pub renamed: bool,
    pub stations: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportIssue {
    pub source: String,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportResult {
    pub station: Option<StationSummary>,
    pub imported: Vec<ImportedFile>,
    pub skipped: Vec<ImportIssue>,
    pub errors: Vec<ImportIssue>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct AssignmentOutcome {
    pub updated_songs: usize,
    pub errors: Vec<BulkActionIssue>,
}

fn collect_folder_audio(dir: &Path, out: &mut Vec<PathBuf>, skipped: &mut Vec<ImportIssue>) -> Result<()> {
    let mut entries: Vec<PathBuf> = fs::read_dir(dir)
        .with_context(|| format!("cannot read source folder {}", dir.display()))?
        .flatten()
        .map(|entry| entry.path())
        .collect();
    entries.sort_by(|a, b| lower_name(a).cmp(&lower_name(b)));
    for path in entries {
        if path.is_dir() {
            if !path
                .file_name()
                .map(|name| name.to_string_lossy().starts_with('.'))
                .unwrap_or(false)
            {
                collect_folder_audio(&path, out, skipped)?;
            }
        } else if path.is_file() {
            if is_supported_audio(&path) {
                out.push(path);
            }
        }
    }
    Ok(())
}

fn unique_destination(dir: &Path, filename: &str) -> (PathBuf, bool) {
    let candidate = dir.join(filename);
    let occupied = |path: &Path| path.exists() || sidecar::find(path).is_some();
    if !occupied(&candidate) {
        return (candidate, false);
    }
    let source = Path::new(filename);
    let stem = source
        .file_stem()
        .map(|value| value.to_string_lossy().into_owned())
        .unwrap_or_else(|| filename.to_string());
    let extension = source
        .extension()
        .map(|value| value.to_string_lossy().into_owned());
    let mut n = 2usize;
    loop {
        let name = match &extension {
            Some(ext) => format!("{stem} ({n}).{ext}"),
            None => format!("{stem} ({n})"),
        };
        let candidate = dir.join(&name);
        if !occupied(&candidate) {
            return (candidate, true);
        }
        n += 1;
        if n > 100_000 {
            return (candidate, true);
        }
    }
}

fn song_relative_path(library_root: &Path, audio: &Path) -> String {
    let root = fs::canonicalize(library_root).unwrap_or_else(|_| library_root.to_path_buf());
    let canonical = fs::canonicalize(audio).unwrap_or_else(|_| audio.to_path_buf());
    if canonical.starts_with(&root) {
        relative_unix(&canonical, &root)
    } else {
        normalize_song_key(&canonical.to_string_lossy())
    }
}

/// Replace the station assignments for one song. An empty list removes the
/// song's assignments.
pub fn set_song_assignments(
    library_root: &Path,
    data_dir: &Path,
    song_query: &str,
    stations: &[String],
) -> Result<Vec<String>> {
    let audio = find_song_in_library(library_root, song_query)?;
    let relative = song_relative_path(library_root, &audio);
    let mut resolved: Vec<String> = Vec::new();
    for query in stations {
        let summary = resolve_catalog_station(query)?;
        if !resolved.iter().any(|item| item == &summary.folder) {
            resolved.push(summary.folder);
        }
    }
    let mut assignments = load_library_assignments(data_dir)?;
    if resolved.is_empty() {
        if relative.starts_with('/') || Path::new(&relative).is_absolute() {
            assignments.insert(relative, Vec::new());
        } else {
            assignments.remove(&relative);
        }
    } else {
        assignments.insert(relative, resolved.clone());
    }
    save_library_assignments(data_dir, &assignments)?;
    Ok(resolved)
}

/// Add or remove one station for several songs in one operation.
pub fn update_song_assignments(
    library_root: &Path,
    data_dir: &Path,
    songs: &[String],
    station_query: &str,
    add: bool,
) -> Result<AssignmentOutcome> {
    let summary = resolve_catalog_station(station_query)?;
    let mut assignments = load_library_assignments(data_dir)?;
    let mut outcome = AssignmentOutcome::default();
    let mut changed = false;
    for query in songs {
        let audio = match find_song_in_library(library_root, query) {
            Ok(audio) => audio,
            Err(err) => {
                outcome.errors.push(BulkActionIssue {
                    path: query.clone(),
                    error: format!("{err:#}"),
                });
                continue;
            }
        };
        let relative = song_relative_path(library_root, &audio);
        let mut remove_key = false;
        {
            let entry = assignments.entry(relative.clone()).or_default();
            if add {
                if !entry.iter().any(|item| item == &summary.folder) {
                    entry.push(summary.folder.clone());
                    changed = true;
                }
            } else {
                let before = entry.len();
                entry.retain(|item| item != &summary.folder);
                if entry.len() != before {
                    changed = true;
                }
                remove_key = entry.is_empty();
            }
        }
        if remove_key && !is_reference_key(&relative) {
            assignments.remove(&relative);
        }
        outcome.updated_songs += 1;
    }
    if changed {
        save_library_assignments(data_dir, &assignments)?;
    }
    Ok(outcome)
}

/// Remove all station assignments from several songs while keeping their audio
/// and metadata sidecars.
pub fn clear_song_assignments(
    library_root: &Path,
    data_dir: &Path,
    songs: &[String],
) -> Result<AssignmentOutcome> {
    let mut assignments = load_library_assignments(data_dir)?;
    let mut outcome = AssignmentOutcome::default();
    let mut changed = false;
    for query in songs {
        let audio = match find_song_in_library(library_root, query) {
            Ok(audio) => audio,
            Err(err) => {
                outcome.errors.push(BulkActionIssue {
                    path: query.clone(),
                    error: format!("{err:#}"),
                });
                continue;
            }
        };
        let relative = song_relative_path(library_root, &audio);
        if is_reference_key(&relative) {
            if assignments.contains_key(&relative) {
                assignments.insert(relative, Vec::new());
                outcome.updated_songs += 1;
                changed = true;
            }
        } else if assignments.remove(&relative).is_some() {
            outcome.updated_songs += 1;
            changed = true;
        }
    }
    if changed {
        save_library_assignments(data_dir, &assignments)?;
    }
    Ok(outcome)
}

fn library_song_path(root: &Path, key: &str) -> PathBuf {
    if is_reference_key(key) {
        PathBuf::from(key)
    } else {
        root.join(key)
    }
}

/// Reference audio files in place without copying them. Folder sources are
/// scanned recursively; source files are never modified or removed. Duplicate
/// content (detected with a cheap sampled fingerprint) reuses the existing
/// library entry. When a station is given, the song is assigned there. Talk
/// stations are rejected by default.
pub fn import_audio(
    library_root: &Path,
    station_query: &str,
    source_paths: &[PathBuf],
    options: &ImportOptions,
) -> Result<ImportResult> {
    fs::create_dir_all(library_root)
        .with_context(|| format!("cannot create library root {}", library_root.display()))?;
    let root = fs::canonicalize(library_root).unwrap_or_else(|_| library_root.to_path_buf());
    let trimmed_station = station_query.trim();
    let station = if trimmed_station.is_empty() {
        None
    } else {
        Some(resolve_catalog_station(trimmed_station)?)
    };
    if let Some(station) = &station {
        if station.kind == "talk" && !options.allow_talk {
            bail!(
                "{} ({}) is a talk station; its music group is not 0xB2. Import is disabled unless allow_talk is set.",
                station.name,
                station.folder
            );
        }
    }
    let mut warnings = station
        .as_ref()
        .map(|item| item.warnings.clone())
        .unwrap_or_default();
    if let Some(station) = &station {
        if station.kind == "talk" && options.allow_talk {
            warnings.push(format!(
                "{} is a talk station; imported songs are experimental",
                station.folder
            ));
        }
        if options.data_dir.is_none() {
            warnings.push(
                "no data directory was supplied; imported songs will not be assigned".to_string(),
            );
        }
    }
    let mut result = ImportResult {
        station: station.clone(),
        imported: Vec::new(),
        skipped: Vec::new(),
        errors: Vec::new(),
        warnings,
    };

    let mut tasks: Vec<PathBuf> = Vec::new();
    let mut seen_sources: HashSet<PathBuf> = HashSet::new();
    for source in source_paths {
        if !source.exists() {
            result.errors.push(ImportIssue {
                source: source.to_string_lossy().into_owned(),
                reason: "source not found".to_string(),
            });
            continue;
        }
        if source.is_dir() {
            let mut collected = Vec::new();
            let mut skipped = Vec::new();
            collect_folder_audio(source, &mut collected, &mut skipped)?;
            if collected.is_empty() {
                result.skipped.push(ImportIssue {
                    source: source.to_string_lossy().into_owned(),
                    reason: "no supported audio files found in folder".to_string(),
                });
            }
            tasks.extend(collected);
            result.skipped.extend(skipped);
        } else if source.is_file() {
            if !is_supported_audio(source) {
                result.errors.push(ImportIssue {
                    source: source.to_string_lossy().into_owned(),
                    reason: format!(
                        "unsupported audio extension (supported: {})",
                        AUDIO_SUFFIXES.join(", ")
                    ),
                });
                continue;
            }
            tasks.push(source.clone());
        } else {
            result.errors.push(ImportIssue {
                source: source.to_string_lossy().into_owned(),
                reason: "source is neither a file nor a folder".to_string(),
            });
        }
    }

    let mut assignments = match &options.data_dir {
        Some(data_dir) => load_library_assignments(data_dir)?,
        None => BTreeMap::new(),
    };
    let mut fingerprints = match &options.data_dir {
        Some(data_dir) => load_fingerprints(data_dir),
        None => BTreeMap::new(),
    };
    let mut assignments_changed = false;
    let mut fingerprints_changed = false;
    let mut known_keys: Vec<String> = assignments.keys().cloned().collect();
    if let Ok(entries) = fs::read_dir(&root) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_file() && is_supported_audio(&path) {
                let key = relative_unix(&path, &root);
                if !known_keys.contains(&key) {
                    known_keys.push(key);
                }
            }
        }
    }

    for source in tasks {
        let canonical_source = fs::canonicalize(&source).unwrap_or_else(|_| source.clone());
        if !seen_sources.insert(canonical_source.clone()) {
            result.skipped.push(ImportIssue {
                source: source.to_string_lossy().into_owned(),
                reason: "duplicate source path".to_string(),
            });
            continue;
        }
        let source_key = if canonical_source.starts_with(&root) {
            relative_unix(&canonical_source, &root)
        } else {
            normalize_song_key(&canonical_source.to_string_lossy())
        };
        let (source_fp, source_fp_changed) =
            match cached_fingerprint(&source_key, &canonical_source, &mut fingerprints) {
                Ok(value) => value,
                Err(err) => {
                    result.errors.push(ImportIssue {
                        source: source.to_string_lossy().into_owned(),
                        reason: format!("cannot read audio content: {err:#}"),
                    });
                    continue;
                }
            };
        if source_fp_changed {
            fingerprints_changed = true;
        }

        let mut target_key: Option<String> = None;
        if assignments.contains_key(&source_key)
            || (!is_reference_key(&source_key) && root.join(&source_key).is_file())
        {
            target_key = Some(source_key.clone());
        } else {
            for key in &known_keys {
                if key == &source_key {
                    continue;
                }
                let candidate = library_song_path(&root, key);
                if !candidate.is_file() || !is_supported_audio(&candidate) {
                    continue;
                }
                let Ok((candidate_fp, changed)) =
                    cached_fingerprint(key, &candidate, &mut fingerprints)
                else {
                    continue;
                };
                if changed {
                    fingerprints_changed = true;
                }
                if candidate_fp.size == source_fp.size && candidate_fp.hash == source_fp.hash {
                    target_key = Some(key.clone());
                    break;
                }
            }
        }
        let key = match target_key {
            Some(key) => key,
            None => {
                let key = source_key;
                assignments.entry(key.clone()).or_default();
                known_keys.push(key.clone());
                fingerprints.insert(key.clone(), source_fp.clone());
                assignments_changed = true;
                fingerprints_changed = true;
                key
            }
        };
        let destination = library_song_path(&root, &key);
        let mut imported_stations: Vec<String> = Vec::new();
        if let Some(station) = &station {
            let entry = assignments.entry(key.clone()).or_default();
            if !entry.iter().any(|item| item == &station.folder) {
                entry.push(station.folder.clone());
                assignments_changed = true;
            }
            imported_stations = entry.clone();
        } else if !assignments.contains_key(&key) {
            assignments.insert(key.clone(), Vec::new());
            assignments_changed = true;
        }
        let sidecar = sidecar::find(&destination)
            .map(|path| path.to_string_lossy().into_owned());
        result.imported.push(ImportedFile {
            source: source.to_string_lossy().into_owned(),
            destination: destination.to_string_lossy().into_owned(),
            relative_path: key,
            sidecar,
            renamed: false,
            stations: imported_stations,
        });
    }
    if let Some(data_dir) = &options.data_dir {
        if assignments_changed {
            save_library_assignments(data_dir, &assignments)?;
        }
        if fingerprints_changed {
            save_fingerprints(data_dir, &fingerprints)?;
        }
    }
    Ok(result)
}

// ---------------------------------------------------------------------------
// Metadata sidecar editing
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SidecarEdit {
    pub path: String,
    pub created: bool,
    pub meta: SongMeta,
    pub value: Value,
}

fn validation_defaults(obj: &Map<String, Value>) -> Map<String, Value> {
    match obj.get("defaults") {
        Some(Value::Object(defaults)) => defaults.clone(),
        _ => Map::new(),
    }
}

fn validate_single_sidecar(audio: &Path, value: &Value) -> Result<SongMeta> {
    let Some(obj) = value.as_object() else {
        bail!("song sidecar must contain a JSON object");
    };
    let defaults = validation_defaults(obj);
    let mut validation_copy = obj.clone();
    let stem = audio
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_default();
    if !validation_copy.contains_key("name") && !validation_copy.contains_key("leaf") {
        validation_copy.insert("name".to_string(), Value::String(stem));
    }
    SongMeta::from_value(&Value::Object(validation_copy), &defaults)
        .with_context(|| format!("invalid metadata for {}", audio.display()))
}

/// Canonical sidecar path for an audio file: existing candidate first, else
/// `<filename>.meta.json`.
pub fn sidecar_path_for_audio(audio: &Path) -> PathBuf {
    sidecar::existing_or_canonical(audio)
}

pub fn read_song_sidecar(audio: &Path) -> Result<Option<(PathBuf, Value)>> {
    let Some(path) = find_sidecar(audio) else {
        return Ok(None);
    };
    let raw = fs::read_to_string(&path)
        .with_context(|| format!("cannot read sidecar {}", path.display()))?;
    let value: Value = serde_json::from_str(&raw)
        .map_err(|err| anyhow!("cannot parse sidecar {}: {err}", path.display()))?;
    if !value.is_object() {
        bail!("sidecar {} must contain a JSON object", path.display());
    }
    Ok(Some((path, value)))
}

fn write_sidecar_atomic(path: &Path, value: &Value) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("cannot create directory {}", parent.display()))?;
    }
    let text = serde_json::to_string_pretty(value)? + "\n";
    fs::write(path, text).with_context(|| format!("cannot write sidecar {}", path.display()))
}

/// Validate a single-song sidecar object through [`crate::meta`] and write it
/// to the canonical `<filename>.meta.json` path. Legacy sidecars are
/// migrated by removing the old file after the new one is written. Unknown
/// fields and key ordering are preserved because validation does not rewrite
/// the caller's JSON object.
pub fn write_song_sidecar(audio: &Path, value: &Value) -> Result<SidecarEdit> {
    let meta = validate_single_sidecar(audio, value)?;
    let existing = sidecar::find(audio);
    let path = sidecar::canonical(audio);
    let created = existing.is_none();
    write_sidecar_atomic(&path, value)?;
    if let Some(old) = existing {
        if old != path {
            let _ = fs::remove_file(old);
        }
    }
    Ok(SidecarEdit {
        path: path.to_string_lossy().into_owned(),
        created,
        meta,
        value: value.clone(),
    })
}

/// Merge fresh analyzer output into any existing source sidecar (preserving
/// existing title/artist/album and unknown fields), then write it to the
/// canonical sidecar path beside the source audio.
pub fn write_analyzed_sidecar(audio: &Path, fresh: &Value) -> Result<SidecarEdit> {
    let existing = read_song_sidecar(audio).ok().flatten().map(|(_, value)| value);
    let mut merged = match existing {
        Some(Value::Object(map)) => map,
        _ => Map::new(),
    };
    if let Some(fresh_obj) = fresh.as_object() {
        for key in ["title", "artist", "album"] {
            let keep_existing = merged.get(key).is_some_and(|value| match value {
                Value::String(text) => !text.trim().is_empty(),
                Value::Array(items) => !items.is_empty(),
                _ => false,
            });
            if !keep_existing {
                if let Some(value) = fresh_obj.get(key) {
                    merged.insert(key.to_string(), value.clone());
                }
            }
        }
        for key in ["markers", "analysis", "duration_ms", "source"] {
            if let Some(value) = fresh_obj.get(key) {
                merged.insert(key.to_string(), value.clone());
            }
        }
        if fresh_obj.get("generator").is_none() {
            merged.remove("generator");
        }
    }
    write_song_sidecar(audio, &Value::Object(merged))
}

/// Merge a patch object into a song sidecar (creating it when absent),
/// preserving existing unknown fields and their value ordering, validate the
/// result through [`crate::meta`], and write it atomically.
pub fn edit_song_meta(audio: &Path, patch: &Value) -> Result<SidecarEdit> {
    let Some(patch_obj) = patch.as_object() else {
        bail!("metadata patch must be a JSON object");
    };
    let canonical = sidecar::canonical(audio);
    let existing_path = find_sidecar(audio);
    let created = existing_path.is_none();
    let mut combined: Map<String, Value> = if let Some(path) = &existing_path {
        let raw = fs::read_to_string(path)
            .with_context(|| format!("cannot read sidecar {}", path.display()))?;
        let value: Value = serde_json::from_str(&raw)
            .map_err(|err| anyhow!("cannot parse sidecar {}: {err}", path.display()))?;
        match value {
            Value::Object(map) => map,
            _ => bail!("sidecar {} must contain a JSON object", path.display()),
        }
    } else {
        Map::new()
    };
    for (key, value) in patch_obj {
        if let Some(existing) = combined.get_mut(key) {
            *existing = value.clone();
        } else {
            combined.insert(key.clone(), value.clone());
        }
    }
    let value = Value::Object(combined);
    let meta = validate_single_sidecar(audio, &value)?;
    write_sidecar_atomic(&canonical, &value)?;
    if let Some(old) = existing_path {
        if old != canonical {
            let _ = fs::remove_file(old);
        }
    }
    Ok(SidecarEdit {
        path: canonical.to_string_lossy().into_owned(),
        created,
        meta,
        value,
    })
}

// ---------------------------------------------------------------------------
// Remove / trash
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default)]
pub struct RemoveOptions {
    /// Data directory whose `trash/<timestamp>/` receives removed files.
    /// When omitted and `permanent` is false, the default data root is used.
    pub data_dir: Option<PathBuf>,
    /// Permanently delete instead of moving to trash.
    pub permanent: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoveOutcome {
    pub song: String,
    pub permanent: bool,
    pub removed: Vec<String>,
    pub trash_dir: Option<String>,
}

/// Find a song inside a flat library root by relative path or unique filename.
pub fn find_song_in_library(library_root: &Path, query: &str) -> Result<PathBuf> {
    let root = fs::canonicalize(library_root).unwrap_or_else(|_| library_root.to_path_buf());
    let query_path = Path::new(query);
    let direct = if query_path.is_absolute() {
        query_path.to_path_buf()
    } else {
        root.join(query_path)
    };
    if direct.is_file() && is_supported_audio(&direct) {
        let canonical = fs::canonicalize(&direct).unwrap_or(direct);
        return Ok(canonical);
    }
    let wanted_name = query.replace('\\', "/");
    let mut candidates: Vec<PathBuf> = Vec::new();
    for entry in fs::read_dir(&root)
        .with_context(|| format!("cannot read library root {}", root.display()))?
        .flatten()
    {
        let path = entry.path();
        if path.is_file() && is_supported_audio(&path) {
            candidates.push(path);
        } else if path.is_dir() {
            // Also see legacy `<station>/<audio>` files before migration.
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') {
                continue;
            }
            if let Ok(children) = fs::read_dir(&path) {
                for child in children.flatten() {
                    let child_path = child.path();
                    if child_path.is_file() && is_supported_audio(&child_path) {
                        candidates.push(child_path);
                    }
                }
            }
        }
    }
    let mut matches = Vec::new();
    for path in candidates {
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        let relative = relative_unix(&path, &root);
        if name.eq_ignore_ascii_case(&wanted_name)
            || relative.eq_ignore_ascii_case(&wanted_name)
        {
            if !matches.contains(&path) {
                matches.push(path);
            }
        }
    }
    match matches.len() {
        0 => bail!("song not found in library: {query}"),
        1 => Ok(matches.remove(0)),
        _ => bail!(
            "song name {query:?} is ambiguous ({} matches); pass a library-relative path",
            matches.len()
        ),
    }
}

fn trash_timestamp_dir(data_dir: &Path) -> PathBuf {
    let base = data_dir.join("trash");
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S").to_string();
    let mut candidate = base.join(&stamp);
    let mut n = 2usize;
    while candidate.exists() {
        candidate = base.join(format!("{stamp}-{n}"));
        n += 1;
    }
    candidate
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BulkActionIssue {
    pub path: String,
    pub error: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct BulkRemoveOutcome {
    pub removed_songs: usize,
    pub removed_files: usize,
    pub trash_dirs: Vec<String>,
    pub errors: Vec<BulkActionIssue>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct BulkMetaDeleteOutcome {
    pub cleared_songs: usize,
    pub removed_files: Vec<String>,
    pub missing: usize,
    pub errors: Vec<BulkActionIssue>,
}

/// Move several library songs (and their sidecars) to trash or delete them.
pub fn remove_songs(
    library_root: &Path,
    songs: &[String],
    options: &RemoveOptions,
) -> BulkRemoveOutcome {
    let mut outcome = BulkRemoveOutcome::default();
    for query in songs {
        match find_song_in_library(library_root, query)
            .and_then(|audio| remove_song(library_root, &audio, options))
        {
            Ok(removed) => {
                outcome.removed_songs += 1;
                outcome.removed_files += removed.removed.len();
                if let Some(dir) = removed.trash_dir {
                    if !outcome.trash_dirs.contains(&dir) {
                        outcome.trash_dirs.push(dir);
                    }
                }
            }
            Err(err) => outcome.errors.push(BulkActionIssue {
                path: query.clone(),
                error: format!("{err:#}"),
            }),
        }
    }
    outcome
}

/// Delete metadata sidecars for several library songs while keeping audio.
/// The next analysis/build regenerates metadata from the audio file.
pub fn delete_song_meta(library_root: &Path, songs: &[String]) -> BulkMetaDeleteOutcome {
    let mut outcome = BulkMetaDeleteOutcome::default();
    for query in songs {
        let audio = match find_song_in_library(library_root, query) {
            Ok(audio) => audio,
            Err(err) => {
                outcome.errors.push(BulkActionIssue {
                    path: query.clone(),
                    error: format!("{err:#}"),
                });
                continue;
            }
        };
        let mut found = false;
        for candidate in sidecar::candidates(&audio) {
            if !candidate.is_file() {
                continue;
            }
            found = true;
            match fs::remove_file(&candidate) {
                Ok(()) => outcome
                    .removed_files
                    .push(candidate.to_string_lossy().into_owned()),
                Err(err) => outcome.errors.push(BulkActionIssue {
                    path: candidate.to_string_lossy().into_owned(),
                    error: format!("{err:#}"),
                }),
            }
        }
        if found {
            outcome.cleared_songs += 1;
        } else {
            outcome.missing += 1;
        }
    }
    outcome
}

/// Remove a library song (audio + matching sidecars). By default files are
/// moved under `<data_dir>/trash/<timestamp>/<file>`; permanent deletion
/// requires `options.permanent = true`. Station assignments are removed too.
pub fn remove_song(
    library_root: &Path,
    song_path: &Path,
    options: &RemoveOptions,
) -> Result<RemoveOutcome> {
    let root = fs::canonicalize(library_root)
        .with_context(|| format!("library root not found: {}", library_root.display()))?;
    let absolute = if song_path.is_absolute() {
        song_path.to_path_buf()
    } else {
        root.join(song_path)
    };
    if !absolute.is_file() {
        bail!("song not found: {}", absolute.display());
    }
    let canonical = fs::canonicalize(&absolute).unwrap_or(absolute);
    let relative = canonical
        .strip_prefix(&root)
        .map(|path| path.to_path_buf())
        .unwrap_or_else(|_| canonical.clone());
    if relative.components().count() < 1 {
        bail!("song must be inside the library root: {}", canonical.display());
    }
    let mut files = vec![canonical.clone()];
    for candidate in sidecar::candidates(&canonical) {
        if candidate.is_file() && !files.contains(&candidate) {
            files.push(candidate);
        }
    }
    let song_relative = relative_unix(&canonical, &root);
    let data_dir = match options.data_dir.clone() {
        Some(dir) => Some(dir),
        None => DataPaths::resolve().ok().map(|paths| paths.root),
    };
    if !canonical.starts_with(&root) {
        // External reference import: remove only the library reference. Do not
        // delete the user's source audio or sidecar.
        if let Some(data_dir) = &data_dir {
            let key = normalize_song_key(&canonical.to_string_lossy());
            let mut map = load_library_assignments(data_dir).unwrap_or_default();
            if map.remove(&key).is_some() || map.remove(&song_relative).is_some() {
                let _ = save_library_assignments(data_dir, &map);
            }
            let mut fingerprints = load_fingerprints(data_dir);
            if fingerprints.remove(&key).is_some() {
                let _ = save_fingerprints(data_dir, &fingerprints);
            }
        }
        return Ok(RemoveOutcome {
            song: normalize_song_key(&canonical.to_string_lossy()),
            permanent: false,
            removed: Vec::new(),
            trash_dir: None,
        });
    }
    let mut removed = Vec::new();
    if options.permanent {
        for file in &files {
            fs::remove_file(file)
                .with_context(|| format!("cannot remove {}", file.display()))?;
            removed.push(file.to_string_lossy().into_owned());
        }
        if let Some(data_dir) = &data_dir {
            remove_assignment_for_song(data_dir, &song_relative);
        }
        return Ok(RemoveOutcome {
            song: song_relative,
            permanent: true,
            removed,
            trash_dir: None,
        });
    }
    let data_dir = match data_dir {
        Some(dir) => dir,
        None => DataPaths::resolve()?.root,
    };
    let trash_dir = trash_timestamp_dir(&data_dir);
    for file in &files {
        let rel = file.strip_prefix(&root).unwrap_or(file);
        let dest = trash_dir.join(rel);
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent)
                .with_context(|| format!("cannot create trash folder {}", parent.display()))?;
        }
        move_path(file, &dest)
            .with_context(|| format!("cannot move {} to trash", file.display()))?;
        removed.push(file.to_string_lossy().into_owned());
    }
    remove_assignment_for_song(&data_dir, &song_relative);
    Ok(RemoveOutcome {
        song: song_relative,
        permanent: false,
        removed,
        trash_dir: Some(trash_dir.to_string_lossy().into_owned()),
    })
}

fn remove_assignment_for_song(data_dir: &Path, song_relative: &str) {
    let mut map = match load_library_assignments(data_dir) {
        Ok(map) => map,
        Err(_) => return,
    };
    let mut changed = false;
    if map.remove(song_relative).is_some() {
        changed = true;
    }
    // Also remove a filename-only key for legacy layouts.
    if let Some(name) = Path::new(song_relative)
        .file_name()
        .map(|value| value.to_string_lossy().into_owned())
    {
        if map.remove(&name).is_some() {
            changed = true;
        }
    }
    if changed {
        let _ = save_library_assignments(data_dir, &map);
    }
    let mut fingerprints = load_fingerprints(data_dir);
    if fingerprints.remove(song_relative).is_some() {
        let _ = save_fingerprints(data_dir, &fingerprints);
    }
}

/// Resolve a configured library root for callers that store it in config.
pub fn configured_library_root(config: &BuilderConfig) -> Option<PathBuf> {
    config
        .source_dir
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

#[cfg(test)]
mod key_tests {
    use super::normalize_song_key;

    #[test]
    fn normalizes_windows_extended_paths() {
        assert_eq!(
            normalize_song_key(r"\\?\R:\Game\Music\Song.mp3"),
            "R:/Game/Music/Song.mp3"
        );
        assert_eq!(
            normalize_song_key("//?/R:/Game/Music/Song.mp3"),
            "R:/Game/Music/Song.mp3"
        );
        assert_eq!(
            normalize_song_key(r"\\?\UNC\server\share\Song.mp3"),
            "//server/share/Song.mp3"
        );
        assert_eq!(normalize_song_key("/tmp/music/Song.mp3"), "/tmp/music/Song.mp3");
        assert_eq!(normalize_song_key("Song.mp3"), "Song.mp3");
    }
}
