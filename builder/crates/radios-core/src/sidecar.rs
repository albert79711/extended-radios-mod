//! Metadata sidecar naming and lookup.
//!
//! New writes use `<audio filename>.meta.json` (for example
//! `Track.mp3.meta.json`). Legacy `<audio filename>.meta` and
//! `<stem>.meta` files remain readable and are migrated when written.

use std::path::{Path, PathBuf};

/// Canonical sidecar path for an audio file.
pub fn canonical(audio: &Path) -> PathBuf {
    match audio.file_name() {
        Some(name) => {
            let mut sidecar = name.to_os_string();
            sidecar.push(".meta.json");
            audio.with_file_name(sidecar)
        }
        None => {
            let mut sidecar = audio.as_os_str().to_os_string();
            sidecar.push(".meta.json");
            PathBuf::from(sidecar)
        }
    }
}

/// Candidate sidecar paths in lookup priority order (newest convention first).
pub fn candidates(audio: &Path) -> Vec<PathBuf> {
    let mut out = Vec::with_capacity(3);
    let mut push = |path: PathBuf| {
        if !out.contains(&path) {
            out.push(path);
        }
    };
    push(canonical(audio));
    if let Some(name) = audio.file_name() {
        let mut extended = name.to_os_string();
        extended.push(".meta");
        push(audio.with_file_name(extended));
    }
    push(audio.with_extension("meta"));
    out
}

/// Find an existing sidecar for an audio file.
pub fn find(audio: &Path) -> Option<PathBuf> {
    candidates(audio).into_iter().find(|path| path.is_file())
}

/// Existing sidecar if present, otherwise the canonical path for a new file.
pub fn existing_or_canonical(audio: &Path) -> PathBuf {
    find(audio).unwrap_or_else(|| canonical(audio))
}

/// Remove legacy sidecar candidates after writing the canonical path.
pub fn remove_legacy_sidecars(audio: &Path) -> Vec<PathBuf> {
    let canonical = canonical(audio);
    let mut removed = Vec::new();
    for candidate in candidates(audio) {
        if candidate == canonical {
            continue;
        }
        if candidate.is_file() && std::fs::remove_file(&candidate).is_ok() {
            removed.push(candidate);
        }
    }
    removed
}

/// Rename a legacy sidecar to the canonical name when the canonical name does
/// not already exist. Returns the canonical path if a migration happened.
pub fn migrate_legacy_to_canonical(audio: &Path) -> Option<PathBuf> {
    let canonical = canonical(audio);
    if canonical.is_file() {
        return None;
    }
    let legacy = candidates(audio)
        .into_iter()
        .find(|path| *path != canonical && path.is_file())?;
    std::fs::rename(&legacy, &canonical).ok()?;
    Some(canonical)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn candidates_prefer_canonical_and_include_legacy_names() {
        let audio = Path::new("music/flash_fm/Artist - Title.mp3");
        let paths = candidates(audio);
        assert_eq!(
            paths[0],
            PathBuf::from("music/flash_fm/Artist - Title.mp3.meta.json")
        );
        assert!(paths.contains(&PathBuf::from(
            "music/flash_fm/Artist - Title.mp3.meta"
        )));
        assert!(paths.contains(&PathBuf::from(
            "music/flash_fm/Artist - Title.meta"
        )));
    }
}
