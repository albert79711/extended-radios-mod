//! Portable data directory resolution and builder configuration state.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::path_util::{normalize_path, path_text};

pub const DATA_DIR_ENV: &str = "EXTENDED_RADIOS_DATA_DIR";
pub const LEGACY_CONFIG_NAME: &str = "builder.config.json";
pub const CONFIG_NAME: &str = "config.json";

#[derive(Debug, Clone)]
pub struct DataPaths {
    pub root: PathBuf,
    pub config_file: PathBuf,
    pub cache_dir: PathBuf,
    pub components_dir: PathBuf,
    pub logs_dir: PathBuf,
    pub work_dir: PathBuf,
    pub bundles_dir: PathBuf,
}

fn expand_tilde(path: &Path) -> PathBuf {
    let raw = path.to_string_lossy();
    if raw == "~" || raw.starts_with("~/") {
        if let Ok(home) = std::env::var("HOME") {
            let mut out = PathBuf::from(home);
            if raw.len() > 2 {
                out.push(&raw[2..]);
            }
            return out;
        }
    }
    path.to_path_buf()
}

fn writable_directory(dir: &Path) -> bool {
    if fs::create_dir_all(dir).is_err() {
        return false;
    }
    let probe = dir.join(format!(".write-test-{}", std::process::id()));
    let ok = fs::write(&probe, b"ok").is_ok();
    let _ = fs::remove_file(&probe);
    ok
}

/// Resolve the portable data directory.
///
/// Order: explicit environment override, `data/` beside the current exe when
/// writable, then the platform user-data directory.
pub fn resolve_data_root() -> Result<PathBuf> {
    if let Ok(override_dir) = std::env::var(DATA_DIR_ENV) {
        if !override_dir.trim().is_empty() {
            return Ok(expand_tilde(Path::new(override_dir.trim())));
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(parent) = exe.parent() {
            let beside = parent.join("data");
            if writable_directory(&beside) {
                return Ok(beside);
            }
        }
    }
    platform_fallback_data_dir()
}

fn platform_fallback_data_dir() -> Result<PathBuf> {
    #[cfg(windows)]
    {
        if let Ok(local) = std::env::var("LOCALAPPDATA") {
            if !local.trim().is_empty() {
                return Ok(PathBuf::from(local).join("ExtendedRadios"));
            }
        }
    }
    if let Ok(xdg) = std::env::var("XDG_DATA_HOME") {
        if !xdg.trim().is_empty() {
            return Ok(PathBuf::from(xdg).join("extended-radios"));
        }
    }
    if let Ok(home) = std::env::var("HOME") {
        if !home.trim().is_empty() {
            return Ok(PathBuf::from(home)
                .join(".local")
                .join("share")
                .join("extended-radios"));
        }
    }
    bail!("cannot determine a writable data directory")
}

impl DataPaths {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        let root = normalize_path(&root.into());
        DataPaths {
            config_file: root.join(CONFIG_NAME),
            cache_dir: root.join("cache"),
            components_dir: root.join("components"),
            logs_dir: root.join("logs"),
            work_dir: root.join("work"),
            bundles_dir: root.join("bundles"),
            root,
        }
    }

    pub fn resolve() -> Result<Self> {
        Ok(Self::new(resolve_data_root()?))
    }

    pub fn library_dir(&self) -> PathBuf {
        self.root.join("library")
    }

    pub fn ensure(&self) -> Result<()> {
        for dir in [
            &self.root,
            &self.cache_dir,
            &self.components_dir,
            &self.logs_dir,
            &self.work_dir,
            &self.bundles_dir,
        ] {
            fs::create_dir_all(dir)
                .with_context(|| format!("cannot create data directory {}", dir.display()))?;
        }
        Ok(())
    }

    pub fn resolve_and_ensure() -> Result<Self> {
        let paths = Self::resolve()?;
        paths.ensure()?;
        Ok(paths)
    }
}

fn default_option<T>() -> Option<T> {
    None
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct BuilderConfig {
    #[serde(default = "default_option")]
    pub source_dir: Option<String>,
    #[serde(default = "default_option")]
    pub prepared_dir: Option<String>,
    #[serde(default = "default_option")]
    pub out_dir: Option<String>,
    #[serde(default = "default_option")]
    pub game_dir: Option<String>,
    #[serde(default = "default_option")]
    pub stock_dir: Option<String>,
    #[serde(default = "default_option")]
    pub native_ref_dir: Option<String>,
    #[serde(default = "default_option")]
    pub dll_path: Option<String>,
    #[serde(default = "default_option")]
    pub ini_path: Option<String>,
    #[serde(default = "default_option")]
    pub ffmpeg_path: Option<String>,
    #[serde(default = "default_option")]
    pub ffprobe_path: Option<String>,
    #[serde(default = "default_option")]
    pub runner_dir: Option<String>,
    #[serde(default = "default_option")]
    pub component_paths: Option<BTreeMap<String, String>>,
    #[serde(default = "default_option")]
    pub encoder: Option<String>,
    #[serde(default = "default_option")]
    pub jobs: Option<i64>,
    #[serde(default = "default_option")]
    pub fade_out: Option<f64>,
    #[serde(default = "default_option")]
    pub target_lufs: Option<f64>,
    #[serde(default = "default_option")]
    pub analyze: Option<bool>,
    #[serde(default = "default_option")]
    pub skip_decode: Option<bool>,
    #[serde(default = "default_option")]
    pub keep_build: Option<bool>,
    #[serde(default = "default_option")]
    pub overwrite: Option<bool>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

pub const PATH_KEYS: [&str; 11] = [
    "source_dir",
    "prepared_dir",
    "out_dir",
    "game_dir",
    "stock_dir",
    "native_ref_dir",
    "dll_path",
    "ini_path",
    "ffmpeg_path",
    "ffprobe_path",
    "runner_dir",
];

impl BuilderConfig {
    pub fn load(path: &Path) -> Result<Self> {
        if !path.is_file() {
            return Ok(Self::default());
        }
        let raw = fs::read_to_string(path)
            .with_context(|| format!("cannot read local config {}", path.display()))?;
        let value: Value = serde_json::from_str(&raw)
            .map_err(|err| anyhow!("cannot read local config {}: {err}", path.display()))?;
        if !value.is_object() {
            bail!("{} must contain a JSON object", path.display());
        }
        serde_json::from_value(value)
            .with_context(|| format!("cannot parse local config {}", path.display()))
    }

    pub fn load_or_default(path: &Path) -> Result<Self> {
        Self::load(path)
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut value = serde_json::to_value(self)?;
        if let Some(obj) = value.as_object_mut() {
            obj.retain(|_, v| !v.is_null());
        }
        fs::write(path, serde_json::to_string_pretty(&value)? + "\n")?;
        Ok(())
    }

    /// Resolve relative path fields against the directory containing the config.
    pub fn resolve_relative_paths(&mut self, base_dir: &Path) {
        let fields: [&mut Option<String>; 11] = [
            &mut self.source_dir,
            &mut self.prepared_dir,
            &mut self.out_dir,
            &mut self.game_dir,
            &mut self.stock_dir,
            &mut self.native_ref_dir,
            &mut self.dll_path,
            &mut self.ini_path,
            &mut self.ffmpeg_path,
            &mut self.ffprobe_path,
            &mut self.runner_dir,
        ];
        for field in fields {
            if let Some(value) = field {
                if value.trim().is_empty() {
                    *field = None;
                    continue;
                }
                let candidate = expand_tilde(Path::new(value.trim()));
                let resolved = if candidate.is_absolute() {
                    candidate
                } else {
                    base_dir.join(candidate)
                };
                *field = Some(path_text(&normalize_path(
                    &fs::canonicalize(&resolved).unwrap_or(resolved),
                )));
            }
        }
        if let Some(paths) = self.component_paths.as_mut() {
            for value in paths.values_mut() {
                let trimmed = value.trim().to_string();
                if trimmed.is_empty() {
                    continue;
                }
                let candidate = expand_tilde(Path::new(&trimmed));
                let resolved = if candidate.is_absolute() {
                    candidate
                } else {
                    base_dir.join(candidate)
                };
                *value = path_text(&normalize_path(
                    &fs::canonicalize(&resolved).unwrap_or(resolved),
                ));
            }
        }
    }

    pub fn load_resolved(path: &Path) -> Result<Self> {
        let mut config = Self::load(path)?;
        if let Some(parent) = path.parent() {
            config.resolve_relative_paths(parent);
        }
        Ok(config)
    }

    /// Import path fields from a legacy `builder.config.json` file.
    pub fn from_legacy(legacy_path: &Path) -> Result<Self> {
        let raw = fs::read_to_string(legacy_path)
            .with_context(|| format!("cannot read local config {}", legacy_path.display()))?;
        let value: Value = serde_json::from_str(&raw)
            .map_err(|err| anyhow!("cannot read local config {}: {err}", legacy_path.display()))?;
        let Some(obj) = value.as_object() else {
            bail!("{} must contain a JSON object", legacy_path.display());
        };
        let mut config = BuilderConfig::default();
        for key in PATH_KEYS {
            if let Some(Value::String(raw_path)) = obj.get(key) {
                if raw_path.trim().is_empty() {
                    continue;
                }
                let candidate = expand_tilde(Path::new(raw_path.trim()));
                let base = legacy_path.parent().unwrap_or_else(|| Path::new("."));
                let resolved = if candidate.is_absolute() {
                    candidate
                } else {
                    base.join(candidate)
                };
                let resolved = fs::canonicalize(&resolved).unwrap_or(resolved);
                let resolved = path_text(&resolved);
                match key {
                    "source_dir" => config.source_dir = Some(resolved),
                    "prepared_dir" => config.prepared_dir = Some(resolved),
                    "out_dir" => config.out_dir = Some(resolved),
                    "game_dir" => config.game_dir = Some(resolved),
                    "stock_dir" => config.stock_dir = Some(resolved),
                    "native_ref_dir" => config.native_ref_dir = Some(resolved),
                    "dll_path" => config.dll_path = Some(resolved),
                    "ini_path" => config.ini_path = Some(resolved),
                    "ffmpeg_path" => config.ffmpeg_path = Some(resolved),
                    "ffprobe_path" => config.ffprobe_path = Some(resolved),
                    "runner_dir" => config.runner_dir = Some(resolved),
                    _ => {}
                }
            }
        }
        Ok(config)
    }

    pub fn merge_missing_from(&mut self, other: &BuilderConfig) {
        if self.source_dir.is_none() {
            self.source_dir = other.source_dir.clone();
        }
        if self.prepared_dir.is_none() {
            self.prepared_dir = other.prepared_dir.clone();
        }
        if self.out_dir.is_none() {
            self.out_dir = other.out_dir.clone();
        }
        if self.game_dir.is_none() {
            self.game_dir = other.game_dir.clone();
        }
        if self.stock_dir.is_none() {
            self.stock_dir = other.stock_dir.clone();
        }
        if self.native_ref_dir.is_none() {
            self.native_ref_dir = other.native_ref_dir.clone();
        }
        if self.dll_path.is_none() {
            self.dll_path = other.dll_path.clone();
        }
        if self.ini_path.is_none() {
            self.ini_path = other.ini_path.clone();
        }
        if self.ffmpeg_path.is_none() {
            self.ffmpeg_path = other.ffmpeg_path.clone();
        }
        if self.ffprobe_path.is_none() {
            self.ffprobe_path = other.ffprobe_path.clone();
        }
        if self.runner_dir.is_none() {
            self.runner_dir = other.runner_dir.clone();
        }
        if self.component_paths.is_none() {
            self.component_paths = other.component_paths.clone();
        }
    }
}

/// Merge path fields from `legacy_path` into `target_config` when present.
pub fn import_legacy_config(legacy_path: &Path, target_config: &Path) -> Result<bool> {
    if !legacy_path.is_file() {
        return Ok(false);
    }
    let legacy = BuilderConfig::from_legacy(legacy_path)?;
    let mut current = BuilderConfig::load(target_config)?;
    current.merge_missing_from(&legacy);
    current.save(target_config)?;
    Ok(true)
}
