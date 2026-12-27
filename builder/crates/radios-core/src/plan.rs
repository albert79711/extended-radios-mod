//! Content hashing, prepared-work cache and incremental build planning.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::library::{LibrarySnapshot, prepared_storage_name, scan_library_with_data};
use crate::prepare::{PrepareOptions, TargetValue, is_minimal_meta, meta_candidates};

pub const PLAN_FORMAT: &str = "extended-radios.build-plan/1";
pub const PREPARE_CACHE_FORMAT: &str = "extended-radios.prepare-cache/2";
pub const PREPARE_CACHE_NAME: &str = "prepared-cache.json";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PlanAction {
    Prepare,
    RefreshMeta,
    Reuse,
    Error,
}

impl PlanAction {
    pub fn as_str(self) -> &'static str {
        match self {
            PlanAction::Prepare => "prepare",
            PlanAction::RefreshMeta => "refreshMeta",
            PlanAction::Reuse => "reuse",
            PlanAction::Error => "error",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanSong {
    pub station_folder: String,
    pub station_name: String,
    pub relative_path: String,
    pub filename: String,
    #[serde(default)]
    pub prepared_filename: String,
    pub leaf: String,
    pub source_size: u64,
    pub source_modified_ns: Option<u64>,
    pub source_sha256: Option<String>,
    pub sidecar_sha256: Option<String>,
    pub prepared_audio_exists: bool,
    pub sidecar_changed: bool,
    pub audio_changed: bool,
    pub action: PlanAction,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UnassignedSong {
    pub relative_path: String,
    pub filename: String,
    pub leaf: String,
    pub size: u64,
    pub modified_ns: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BuildPlan {
    pub format: String,
    pub library_root: String,
    pub prepared_root: String,
    pub options_key: String,
    pub total_songs: usize,
    pub prepare_audio_count: usize,
    pub refresh_meta_count: usize,
    pub reuse_count: usize,
    pub error_count: usize,
    pub songs: Vec<PlanSong>,
    #[serde(default)]
    pub unassigned: Vec<UnassignedSong>,
    pub warnings: Vec<String>,
}

impl BuildPlan {
    pub fn requires_work(&self) -> bool {
        self.prepare_audio_count > 0 || self.refresh_meta_count > 0
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PrepareCacheEntry {
    pub relative_path: String,
    pub filename: String,
    pub leaf: String,
    pub source_sha256: String,
    pub source_size: u64,
    pub source_modified_ns: Option<u64>,
    pub sidecar_sha256: Option<String>,
    pub prepared_audio_exists: bool,
    pub meta_state: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PrepareCache {
    pub format: String,
    pub options_key: String,
    pub entries: BTreeMap<String, PrepareCacheEntry>,
}

impl Default for PrepareCache {
    fn default() -> Self {
        PrepareCache {
            format: PREPARE_CACHE_FORMAT.to_string(),
            options_key: String::new(),
            entries: BTreeMap::new(),
        }
    }
}

pub fn prepare_cache_path(work_dir: &Path) -> PathBuf {
    work_dir.join(PREPARE_CACHE_NAME)
}

pub fn load_prepare_cache(work_dir: &Path) -> PrepareCache {
    let path = prepare_cache_path(work_dir);
    let Ok(raw) = fs::read_to_string(path) else {
        return PrepareCache::default();
    };
    let Ok(cache) = serde_json::from_str::<PrepareCache>(&raw) else {
        return PrepareCache::default();
    };
    if cache.format != PREPARE_CACHE_FORMAT {
        return PrepareCache::default();
    }
    cache
}

pub fn save_prepare_cache(work_dir: &Path, cache: &PrepareCache) -> Result<()> {
    let path = prepare_cache_path(work_dir);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("cannot create directory {}", parent.display()))?;
    }
    let text = serde_json::to_string_pretty(cache)? + "\n";
    fs::write(&path, text).with_context(|| format!("cannot write {}", path.display()))
}

fn sha256_bytes(data: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(data);
    hex::encode(hasher.finalize())
}

pub fn sha256_file(path: &Path) -> Result<String> {
    let data = fs::read(path).with_context(|| format!("cannot read {}", path.display()))?;
    Ok(sha256_bytes(&data))
}

/// Deterministic fingerprint of the preparation options that affect audio
/// output or analysis. Changing any of these invalidates cached audio.
pub fn prepare_options_key(options: &PrepareOptions) -> String {
    let target = |value: TargetValue| match value {
        TargetValue::Auto => "auto".to_string(),
        TargetValue::Value(number) => format!("{number}"),
    };
    // Analysis flags do not change encoded audio; changing them only
    // refreshes metadata in the analyze stage instead of re-encoding.
    let text = format!(
        "trim={};silence_db={};silence_pad={};fade_out={};target_lufs={};target_tp={};target_lra={};reference_dir={}",
        options.trim,
        options.silence_db,
        options.silence_pad,
        options.fade_out,
        target(options.target_lufs),
        target(options.target_tp),
        options.target_lra,
        options
            .reference_dir
            .as_ref()
            .map(|path| path.to_string_lossy().into_owned())
            .unwrap_or_default(),
    );
    sha256_bytes(text.as_bytes())
}

pub fn source_sidecar_path(source: &Path) -> Option<PathBuf> {
    meta_candidates(source)
        .into_iter()
        .find(|path| path.is_file())
}

pub fn source_sidecar_sha256(source: &Path) -> Result<Option<String>> {
    match source_sidecar_path(source) {
        Some(path) => Ok(Some(sha256_file(&path)?)),
        None => Ok(None),
    }
}

fn effective_station_filter(options: &PrepareOptions, folder: &str) -> bool {
    if options.only.is_empty() {
        return true;
    }
    let wanted = folder.to_lowercase();
    options
        .only
        .iter()
        .any(|value| value.trim().to_lowercase() == wanted)
}

/// Scan a library and plan incremental prepare/analyze work against the
/// prepared cache under `<work_dir>/prepared-cache.json`.
pub fn plan_changes(
    library_root: &Path,
    work_dir: &Path,
    options: &PrepareOptions,
    allow_talk: bool,
) -> Result<BuildPlan> {
    let data_dir = work_dir.parent().unwrap_or(work_dir);
    let snapshot: LibrarySnapshot = scan_library_with_data(library_root, Some(data_dir))?;
    let root = PathBuf::from(&snapshot.library_root);
    let prepared_root = work_dir.join("prepared");
    let options_key = prepare_options_key(options);
    let cache = load_prepare_cache(work_dir);
    let cache_valid = cache.format == PREPARE_CACHE_FORMAT && cache.options_key == options_key;
    let mut warnings = Vec::new();
    let mut songs = Vec::new();
    let mut prepare_audio_count = 0usize;
    let mut refresh_meta_count = 0usize;
    let mut reuse_count = 0usize;
    let mut error_count = 0usize;

    let unassigned_songs: Vec<UnassignedSong> = snapshot
        .songs
        .iter()
        .filter(|song| song.stations.is_empty())
        .map(|song| UnassignedSong {
            relative_path: song.relative_path.clone(),
            filename: song.filename.clone(),
            leaf: song.leaf.clone(),
            size: song.size,
            modified_ns: song.modified_ns,
        })
        .collect();
    if !unassigned_songs.is_empty() {
        warnings.push(format!(
            "{} unassigned song(s) skipped in bundle; metadata is analyzed only",
            unassigned_songs.len()
        ));
    }

    for station in &snapshot.stations {
        let has_songs = !station.songs.is_empty();
        if !station.recognized {
            if has_songs {
                warnings.push(format!(
                    "{}: unrecognized station folder skipped; move songs to a recognized station folder or add a station.json mapping",
                    station.folder
                ));
            }
            continue;
        }
        if options.flat_station.is_none() && !effective_station_filter(options, &station.folder) {
            continue;
        }
        if station.kind == "talk" && !allow_talk {
            if has_songs {
                warnings.push(format!(
                    "{}: talk station skipped; its music group is not 0xB2",
                    station.folder
                ));
            }
            continue;
        }
        if station.kind == "premixed" && has_songs {
            warnings.push(format!(
                "{}: premixed station: custom songs play and rotate normally. Its native pool is one long premixed bank, so with many customs it is rarely reached; when reached, it plays through until the game resets radio use (idle timeout or save load).",
                station.folder
            ));
        }
        for song in &station.songs {
            let source = root.join(&song.relative_path);
            let prepared_name = prepared_storage_name(&song.filename, &song.leaf);
            let prepared_audio = prepared_root.join(&prepared_name);
            let prepared_audio_exists = prepared_audio.is_file();
            let prepared_meta = crate::sidecar::find(&prepared_audio)
                .unwrap_or_else(|| crate::sidecar::canonical(&prepared_audio));
            let prepared_meta_exists = prepared_meta.is_file();
            let entry = cache_valid
                .then(|| cache.entries.get(&song.relative_path))
                .flatten();
            // Reuse the cached content hash when the file's size and mtime are
            // unchanged. Hashing every source file on each Build-tab refresh is
            // expensive for large libraries.
            let source_hash = match entry {
                Some(entry)
                    if song.modified_ns.is_some()
                        && entry.source_size == song.size
                        && entry.source_modified_ns == song.modified_ns =>
                {
                    entry.source_sha256.clone()
                }
                _ => match sha256_file(&source) {
                    Ok(hash) => hash,
                    Err(err) => {
                        error_count += 1;
                        songs.push(PlanSong {
                            station_folder: station.folder.clone(),
                            station_name: station.name.clone(),
                            relative_path: song.relative_path.clone(),
                            filename: song.filename.clone(),
                            prepared_filename: prepared_name.clone(),
                            leaf: song.leaf.clone(),
                            source_size: song.size,
                            source_modified_ns: song.modified_ns,
                            source_sha256: None,
                            sidecar_sha256: None,
                            prepared_audio_exists,
                            sidecar_changed: false,
                            audio_changed: false,
                            action: PlanAction::Error,
                            reason: format!("{err:#}"),
                        });
                        continue;
                    }
                },
            };
            let sidecar_path = source_sidecar_path(&source);
            let sidecar_hash = match sidecar_path.as_ref() {
                Some(path) => match sha256_file(path) {
                    Ok(hash) => Some(hash),
                    Err(err) => {
                        error_count += 1;
                        songs.push(PlanSong {
                            station_folder: station.folder.clone(),
                            station_name: station.name.clone(),
                            relative_path: song.relative_path.clone(),
                            filename: song.filename.clone(),
                            prepared_filename: prepared_name.clone(),
                            leaf: song.leaf.clone(),
                            source_size: song.size,
                            source_modified_ns: song.modified_ns,
                            source_sha256: Some(source_hash.clone()),
                            sidecar_sha256: None,
                            prepared_audio_exists,
                            sidecar_changed: false,
                            audio_changed: false,
                            action: PlanAction::Error,
                            reason: format!("{err:#}"),
                        });
                        continue;
                    }
                },
                None => None,
            };
            let audio_changed = match entry {
                Some(entry) => entry.source_sha256 != source_hash || !prepared_audio_exists,
                None => true,
            };
            let sidecar_changed = match entry {
                Some(entry) => entry.sidecar_sha256 != sidecar_hash,
                None => true,
            };
            let source_meta_minimal = sidecar_path
                .as_ref()
                .is_some_and(|path| is_minimal_meta(path));
            let meta_minimal = prepared_meta_exists && is_minimal_meta(&prepared_meta);
            let meta_missing = !prepared_meta_exists;
            let needs_meta = if audio_changed {
                true
            } else if options.reanalyze {
                true
            } else if sidecar_changed {
                true
            } else if meta_missing {
                sidecar_hash.is_some() || options.analyze
            } else if options.analyze && (meta_minimal || source_meta_minimal) {
                true
            } else if entry.is_some_and(|entry| {
                entry.meta_state.as_deref() == Some("missing") && options.analyze
            }) {
                true
            } else {
                false
            };
            let (action, reason) = if audio_changed {
                if entry.is_none() {
                    (PlanAction::Prepare, "new source or changed prepare options")
                } else if !prepared_audio_exists {
                    (PlanAction::Prepare, "prepared audio missing")
                } else {
                    (PlanAction::Prepare, "source audio content changed")
                }
            } else if needs_meta {
                if sidecar_changed {
                    (PlanAction::RefreshMeta, "source sidecar changed")
                } else if options.reanalyze {
                    (PlanAction::RefreshMeta, "reanalyze requested")
                } else if meta_missing {
                    (PlanAction::RefreshMeta, "prepared sidecar missing")
                } else {
                    (PlanAction::RefreshMeta, "sidecar needs analysis refresh")
                }
            } else {
                (PlanAction::Reuse, "prepared audio and sidecar unchanged")
            };
            match action {
                PlanAction::Prepare => prepare_audio_count += 1,
                PlanAction::RefreshMeta => refresh_meta_count += 1,
                PlanAction::Reuse => reuse_count += 1,
                PlanAction::Error => error_count += 1,
            }
            songs.push(PlanSong {
                station_folder: station.folder.clone(),
                station_name: station.name.clone(),
                relative_path: song.relative_path.clone(),
                filename: song.filename.clone(),
                prepared_filename: prepared_name.clone(),
                leaf: song.leaf.clone(),
                source_size: song.size,
                source_modified_ns: song.modified_ns,
                source_sha256: Some(source_hash),
                sidecar_sha256: sidecar_hash,
                prepared_audio_exists,
                sidecar_changed,
                audio_changed,
                action,
                reason: reason.to_string(),
            });
        }
    }

    Ok(BuildPlan {
        format: PLAN_FORMAT.to_string(),
        library_root: snapshot.library_root,
        prepared_root: prepared_root.to_string_lossy().into_owned(),
        options_key,
        total_songs: songs.len(),
        prepare_audio_count,
        refresh_meta_count,
        reuse_count,
        error_count,
        songs,
        unassigned: unassigned_songs,
        warnings,
    })
}
