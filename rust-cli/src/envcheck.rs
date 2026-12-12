//! Discovery of the Python builder and the external tools it currently needs.

use std::env;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct Tool {
    pub command: String,
    pub path: Option<PathBuf>,
}

impl Tool {
    pub fn found(&self) -> bool {
        self.path.is_some()
    }

    pub fn display(&self) -> String {
        match &self.path {
            Some(path) => format!("{} ({})", self.command, path.display()),
            None => format!("{} (not found)", self.command),
        }
    }
}

pub fn locate_tool(name: &str) -> Tool {
    Tool {
        command: name.to_string(),
        path: find_on_path(name),
    }
}

pub fn locate_python(explicit: Option<&str>) -> Tool {
    if let Some(value) = explicit {
        let value = value.trim();
        if value.is_empty() {
            return Tool {
                command: "python3".to_string(),
                path: None,
            };
        }
        if looks_like_path(value) {
            let path = PathBuf::from(value);
            let found = if path.is_file() {
                std::fs::canonicalize(&path).ok()
            } else {
                None
            };
            return Tool {
                command: value.to_string(),
                path: found,
            };
        }
        return Tool {
            command: value.to_string(),
            path: find_on_path(value),
        };
    }

    for name in ["python3", "python", "py"] {
        if let Some(path) = find_on_path(name) {
            return Tool {
                // The Windows launcher needs its version selector.
                command: if name == "py" {
                    "py -3".to_string()
                } else {
                    name.to_string()
                },
                path: Some(path),
            };
        }
    }

    Tool {
        command: "python3".to_string(),
        path: None,
    }
}

pub fn locate_builder(explicit: Option<&Path>, cwd: &Path, exe: &Path) -> Tool {
    if let Some(path) = explicit {
        let absolute = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
        let found = if absolute.is_file() {
            std::fs::canonicalize(&absolute).ok()
        } else {
            None
        };
        return Tool {
            command: path.display().to_string(),
            path: found,
        };
    }

    if let Some(root) = env::var_os("EXTENDED_RADIOS_ROOT") {
        let candidate = PathBuf::from(root).join("tools").join("build_bundle.py");
        if candidate.is_file() {
            return builder_tool(candidate);
        }
    }

    let mut bases = vec![cwd.to_path_buf()];
    if let Some(parent) = exe.parent() {
        bases.push(parent.to_path_buf());
    }

    let mut seen = Vec::new();
    for base in bases {
        for ancestor in base.ancestors().take(6) {
            for relative in [
                Path::new("tools").join("build_bundle.py"),
                PathBuf::from("build_bundle.py"),
            ] {
                let candidate = ancestor.join(relative);
                if seen.contains(&candidate) {
                    continue;
                }
                seen.push(candidate.clone());
                if candidate.is_file() {
                    return builder_tool(candidate);
                }
            }
        }
    }

    Tool {
        command: "tools/build_bundle.py".to_string(),
        path: None,
    }
}

fn builder_tool(path: PathBuf) -> Tool {
    Tool {
        command: "tools/build_bundle.py".to_string(),
        path: Some(path),
    }
}

/// Locate the probe DLL that the builder copies into the bundle.
pub fn locate_probe_dll(builder: &Tool, cwd: &Path) -> Option<PathBuf> {
    let mut roots = Vec::new();
    if let Some(path) = &builder.path {
        if let Some(root) = path.parent().and_then(Path::parent) {
            roots.push(root.to_path_buf());
        }
    }
    roots.push(cwd.to_path_buf());

    for root in roots {
        for ancestor in root.ancestors().take(4) {
            for relative in [
                "probe/target/x86_64-pc-windows-msvc/release/extended_radios_probe.dll",
                "probe/target/release/extended_radios_probe.dll",
                "probe/dist/extended-radios-probe.dll",
            ] {
                let candidate = ancestor.join(relative);
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
    }
    None
}

/// Best-effort check for the gta6x checkout used by stock auto-extraction.
pub fn locate_gta6x(builder: &Tool, cwd: &Path) -> Option<PathBuf> {
    if let Some(value) = env::var_os("GTA6X_DIR") {
        let candidate = PathBuf::from(value);
        if candidate.join("gta6x").is_dir() {
            return Some(candidate);
        }
    }

    let mut roots = Vec::new();
    if let Some(path) = &builder.path {
        if let Some(root) = path.parent().and_then(Path::parent) {
            roots.push(root.to_path_buf());
        }
    }
    roots.push(cwd.to_path_buf());

    for root in roots {
        for ancestor in root.ancestors().take(4) {
            for relative in ["base_game_binaries/explorer", "explorer", "gta6-explorer"] {
                let candidate = ancestor.join(relative);
                if candidate.join("gta6x").is_dir() {
                    return Some(candidate);
                }
            }
        }
    }
    None
}

pub fn find_on_path(name: &str) -> Option<PathBuf> {
    let path_var = env::var_os("PATH")?;
    let names = executable_names(name);
    for directory in env::split_paths(&path_var) {
        for candidate_name in &names {
            let candidate = directory.join(candidate_name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

#[cfg(windows)]
fn executable_names(name: &str) -> Vec<String> {
    let mut names = vec![name.to_string()];
    if Path::new(name).extension().is_none() {
        for extension in ["exe", "cmd", "bat"] {
            names.push(format!("{name}.{extension}"));
        }
    }
    names
}

#[cfg(not(windows))]
fn executable_names(name: &str) -> Vec<String> {
    vec![name.to_string()]
}

pub fn looks_like_path(value: &str) -> bool {
    Path::new(value).is_absolute() || value.contains('/') || value.contains('\\')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_path_is_not_treated_as_a_path_search() {
        let tool = locate_python(Some("/definitely/not/python"));
        assert!(!tool.found());
    }

    #[test]
    fn missing_builder_is_reported() {
        let tool = locate_builder(
            Some(Path::new("/definitely/not/build_bundle.py")),
            Path::new("/"),
            Path::new("/extended-radios"),
        );
        assert!(!tool.found());
    }
}
