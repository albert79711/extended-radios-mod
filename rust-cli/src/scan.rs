//! Input-folder discovery and validation.
//!
//! These rules mirror `tools/build_bundle.py` closely enough to catch mistakes
//! before the Python builder runs. The Python implementation remains the source
//! of truth for actual leaf naming, metadata parsing, encoding and validation.

use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::fs::{self, File};
use std::path::{Path, PathBuf};

pub const AUDIO_SUFFIXES: &[&str] = &["mp3", "flac", "wav", "ogg", "opus", "m4a", "aac"];
pub const MAX_SONGS: usize = 500;

#[derive(Debug, Clone)]
pub struct Song {
    pub path: PathBuf,
    pub leaf: String,
    pub approximate_leaf: bool,
    pub meta: Option<PathBuf>,
    pub bytes: u64,
}

#[derive(Debug)]
pub struct Scan {
    pub songs: Vec<Song>,
    pub missing_meta: usize,
    pub approximate_leaves: usize,
    pub renamed_leaves: Vec<(String, String)>,
    pub total_bytes: u64,
}

/// Pick the station folder the way the Python builder does: a nested station
/// folder wins; otherwise a flat folder of audio files is accepted.
pub fn resolve_station_dir(target: &Path, station_folder: &str) -> Result<PathBuf, String> {
    let nested = target.join(station_folder);
    if nested.is_dir() {
        return Ok(nested);
    }

    if directory_has_audio(target)? {
        return Ok(target.to_path_buf());
    }

    Err(format!(
        "{} has no {station_folder}/ folder and no audio files at its root",
        target.display()
    ))
}

pub fn scan_songs(station_dir: &Path) -> Result<Scan, String> {
    let entries = fs::read_dir(station_dir).map_err(|error| {
        format!(
            "cannot read station folder {}: {error}",
            station_dir.display()
        )
    })?;

    let mut files = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|error| {
            format!(
                "cannot read an entry in station folder {}: {error}",
                station_dir.display()
            )
        })?;
        let path = entry.path();
        if is_audio(&path) {
            files.push(path);
        }
    }

    files.sort_by(|left, right| {
        file_name_lower(left)
            .cmp(&file_name_lower(right))
            .then_with(|| left.cmp(right))
    });

    if files.is_empty() {
        return Err(format!("no audio files in {}", station_dir.display()));
    }
    if files.len() > MAX_SONGS {
        return Err(format!(
            "{} songs exceeds the {MAX_SONGS}-song library limit",
            files.len()
        ));
    }

    let mut used = BTreeSet::new();
    let mut songs = Vec::with_capacity(files.len());
    let mut missing_meta = 0usize;
    let mut approximate_leaves = 0usize;
    let mut renamed_leaves = Vec::new();
    let mut total_bytes = 0u64;

    for path in files {
        let stem_os = path.file_stem().unwrap_or_else(|| OsStr::new("song"));
        let stem_lossy = stem_os.to_string_lossy();
        let (base_leaf, approximate) = sanitize_leaf(&stem_lossy);
        let approximate = approximate || stem_os.to_str().is_none();
        if approximate {
            approximate_leaves += 1;
        }

        let mut leaf = base_leaf.clone();
        let mut suffix = 2u32;
        while used.contains(&leaf) {
            leaf = format!("{base_leaf}_{suffix}");
            suffix += 1;
        }
        used.insert(leaf.clone());
        if leaf != base_leaf {
            renamed_leaves.push((base_leaf, leaf.clone()));
        }

        let mut meta_path = path.with_extension("meta");
        if !meta_path.is_file() {
            if let Some(name) = path.file_name() {
                let mut appended = name.to_os_string();
                appended.push(".meta");
                meta_path = path.with_file_name(appended);
            }
        }
        let meta = if meta_path.is_file() {
            File::open(&meta_path).map_err(|error| {
                format!("cannot read metadata {}: {error}", meta_path.display())
            })?;
            Some(meta_path)
        } else {
            missing_meta += 1;
            None
        };

        let metadata = fs::metadata(&path)
            .map_err(|error| format!("cannot stat {}: {error}", path.display()))?;
        File::open(&path)
            .map_err(|error| format!("cannot read audio file {}: {error}", path.display()))?;
        total_bytes = total_bytes.saturating_add(metadata.len());

        songs.push(Song {
            path,
            leaf,
            approximate_leaf: approximate,
            meta,
            bytes: metadata.len(),
        });
    }

    Ok(Scan {
        songs,
        missing_meta,
        approximate_leaves,
        renamed_leaves,
        total_bytes,
    })
}

/// ASCII-only preview of the builder's NFKD sanitizer.
///
/// The returned bool means the result may differ from Python because the name
/// contains non-ASCII characters (Python transliterates them with NFKD first).
pub fn sanitize_leaf(stem: &str) -> (String, bool) {
    let approximate = !stem.is_ascii();
    let mut output = String::new();
    let mut pending_separator = false;

    for character in stem.chars() {
        if character.is_ascii_alphanumeric() {
            if pending_separator && !output.is_empty() {
                output.push('_');
            }
            pending_separator = false;
            output.push(character.to_ascii_lowercase());
        } else {
            pending_separator = true;
        }
    }

    if output.len() > 48 {
        output.truncate(48);
    }
    while output.ends_with('_') {
        output.pop();
    }
    if output.is_empty() {
        output.push_str("song");
    }

    (output, approximate)
}

pub fn is_audio(path: &Path) -> bool {
    if !path.is_file() {
        return false;
    }
    match path.extension().and_then(OsStr::to_str) {
        Some(extension) => AUDIO_SUFFIXES
            .iter()
            .any(|known| known.eq_ignore_ascii_case(extension)),
        None => false,
    }
}

fn directory_has_audio(path: &Path) -> Result<bool, String> {
    let entries = fs::read_dir(path)
        .map_err(|error| format!("cannot read source folder {}: {error}", path.display()))?;
    for entry in entries {
        let entry = entry.map_err(|error| {
            format!(
                "cannot read an entry in source folder {}: {error}",
                path.display()
            )
        })?;
        if is_audio(&entry.path()) {
            return Ok(true);
        }
    }
    Ok(false)
}

fn file_name_lower(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().to_lowercase())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn leaf_matches_builder_style_for_ascii() {
        assert_eq!(sanitize_leaf("Midnight Drive").0, "midnight_drive");
        assert_eq!(sanitize_leaf("  A--B  ").0, "a_b");
        assert_eq!(sanitize_leaf("").0, "song");
        assert_eq!(sanitize_leaf("!!!").0, "song");
        assert_eq!(sanitize_leaf("Song.Name").0, "song_name");
    }

    #[test]
    fn leaf_truncates_to_48_characters() {
        let long = "a".repeat(80);
        let (leaf, _) = sanitize_leaf(&long);
        assert_eq!(leaf.len(), 48);
        assert_eq!(leaf, "a".repeat(48));
    }

    #[test]
    fn non_ascii_is_flagged_approximate() {
        let (leaf, approximate) = sanitize_leaf("Café");
        assert!(approximate);
        assert_eq!(leaf, "caf");
    }

    #[test]
    fn audio_suffixes_are_case_insensitive() {
        let base = std::env::temp_dir().join(format!("er-suffix-{}", std::process::id()));
        fs::create_dir_all(&base).unwrap();
        let upper = base.join("SONG.MP3");
        fs::write(&upper, b"x").unwrap();
        assert!(is_audio(&upper));
        let _ = fs::remove_dir_all(base);
    }

    #[test]
    fn station_folder_falls_back_to_flat_root() {
        let base = std::env::temp_dir().join(format!("er-station-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();
        fs::write(base.join("track.flac"), b"x").unwrap();
        assert_eq!(resolve_station_dir(&base, "flash_fm").unwrap(), base);
        let _ = fs::remove_dir_all(base);
    }
}
