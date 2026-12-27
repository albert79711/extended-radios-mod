//! Path normalization helpers.

use std::fs;
use std::path::{Path, PathBuf};

/// Strip Windows extended-length path prefixes such as `\\?\` and `\\?\UNC\`.
pub fn strip_windows_extended_prefix(value: &str) -> String {
    if let Some(rest) = value.strip_prefix(r"\\?\UNC\") {
        return format!(r"\\{}", rest);
    }
    if let Some(rest) = value.strip_prefix(r"\\?\") {
        return rest.to_string();
    }
    if let Some(rest) = value.strip_prefix(r"\??\") {
        return rest.to_string();
    }
    if let Some(rest) = value.strip_prefix("//?/UNC/") {
        return format!("//{}", rest);
    }
    if let Some(rest) = value.strip_prefix("//?/") {
        return rest.to_string();
    }
    if let Some(rest) = value.strip_prefix("/??/") {
        return rest.to_string();
    }
    value.to_string()
}

/// Convert a path to display/config text without a Windows verbatim prefix.
pub fn path_text(path: &Path) -> String {
    strip_windows_extended_prefix(&path.to_string_lossy())
}

/// Normalize a path without accessing the filesystem.
pub fn normalize_path(path: &Path) -> PathBuf {
    PathBuf::from(path_text(path))
}

/// Canonicalize a path for internal use and strip Windows verbatim prefixes.
pub fn canonicalize_normalized(path: &Path) -> PathBuf {
    let resolved = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    normalize_path(&resolved)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_windows_extended_prefixes() {
        assert_eq!(
            strip_windows_extended_prefix(r"\\?\R:\Game\Music"),
            r"R:\Game\Music"
        );
        assert_eq!(strip_windows_extended_prefix("//?/R:/Game/Music"), "R:/Game/Music");
        assert_eq!(
            strip_windows_extended_prefix(r"\\?\UNC\server\share\Music"),
            r"\\server\share\Music"
        );
        assert_eq!(
            strip_windows_extended_prefix("//?/UNC/server/share/Music"),
            "//server/share/Music"
        );
        assert_eq!(strip_windows_extended_prefix(r"\??\R:\Game"), r"R:\Game");
        assert_eq!(strip_windows_extended_prefix("/tmp/music"), "/tmp/music");
    }
}
