//! VISE runner discovery, safe bundle install/backup/verify/rollback and zip
//! export.

use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Component, Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::components::sha256_file;
use crate::config::BuilderConfig;

pub const INSTALL_STATE_FORMAT: &str = "extended-radios.install-state/1";
pub const BACKUP_FORMAT: &str = "extended-radios.install-backup/1";
pub const INSTALL_STATE_DIR: &str = "install";
pub const INSTALL_STATE_NAME: &str = "state.json";
pub const BACKUP_MANIFEST_NAME: &str = "backup.json";
pub const PLUGIN_ASI: &str = "plugins/extended-radios.asi";
pub const PLUGIN_INI: &str = "plugins/extended-radios.ini";
pub const PLUGIN_BUNDLE_DIR: &str = "plugins/extended-radios";

#[derive(Debug, Clone, Default)]
pub struct RunnerHints {
    /// Explicit paths supplied by a user/CLI setting.
    pub explicit: Vec<PathBuf>,
    /// Folders to check directly, their immediate children, and generic
    /// `game-dir.txt` / `runner-dir.txt` pointer files inside them.
    pub search_dirs: Vec<PathBuf>,
    /// Configured runner path from `config.json`.
    pub config_runner_dir: Option<PathBuf>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunnerInfo {
    pub root: String,
    pub plugins_dir: String,
    pub has_plugins_dir: bool,
    pub has_mods_dir: bool,
    pub has_vise_ini: bool,
    pub existing_plugin: bool,
    pub description: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunnerCandidate {
    pub path: String,
    pub source: String,
    pub info: RunnerInfo,
}

fn expand_tilde(path: &Path) -> PathBuf {
    let raw = path.to_string_lossy();
    if raw == "~" || raw.starts_with("~/") {
        if let Ok(home) = env::var("HOME") {
            let mut out = PathBuf::from(home);
            if raw.len() > 2 {
                out.push(&raw[2..]);
            }
            return out;
        }
    }
    path.to_path_buf()
}

fn lexical_absolute(path: &Path) -> PathBuf {
    let expanded = expand_tilde(path);
    if expanded.is_absolute() {
        expanded
    } else {
        env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(expanded)
    }
}

/// Validate that a folder looks like a VISE runner folder.
pub fn validate_runner(path: &Path) -> Result<RunnerInfo> {
    let absolute = lexical_absolute(path);
    if !absolute.exists() {
        bail!("runner folder not found: {}", absolute.display());
    }
    if !absolute.is_dir() {
        bail!("runner path is not a folder: {}", absolute.display());
    }
    let root = fs::canonicalize(&absolute).unwrap_or(absolute);
    let plugins_dir = root.join("plugins");
    let has_plugins_dir = plugins_dir.is_dir();
    let has_mods_dir = root.join("mods").is_dir();
    let has_vise_ini = root.join("vise.ini").is_file();
    if !has_plugins_dir && !has_vise_ini {
        bail!(
            "not a VISE runner folder (missing plugins/ directory and vise.ini): {}",
            root.display()
        );
    }
    let existing_plugin = root.join(PLUGIN_ASI).is_file()
        || root.join(PLUGIN_BUNDLE_DIR).is_dir();
    let mut parts = Vec::new();
    if has_plugins_dir {
        parts.push("plugins/ present");
    } else {
        parts.push("plugins/ will be created on install");
    }
    if has_mods_dir {
        parts.push("mods/ present");
    }
    if has_vise_ini {
        parts.push("vise.ini present");
    }
    if existing_plugin {
        parts.push("existing extended-radios plugin files found");
    }
    let description = format!("VISE runner at {} ({})", root.display(), parts.join(", "));
    Ok(RunnerInfo {
        root: root.to_string_lossy().into_owned(),
        plugins_dir: plugins_dir.to_string_lossy().into_owned(),
        has_plugins_dir,
        has_mods_dir,
        has_vise_ini,
        existing_plugin,
        description,
    })
}

fn unquote_pointer(text: &str) -> String {
    let trimmed = text.trim().trim_matches('\u{feff}');
    let unquoted = trimmed
        .strip_prefix('"')
        .and_then(|value| value.strip_suffix('"'))
        .unwrap_or(trimmed);
    unquoted.trim().to_string()
}

fn add_candidate(
    out: &mut Vec<RunnerCandidate>,
    seen: &mut BTreeSet<String>,
    path: &Path,
    source: &str,
) {
    let Ok(info) = validate_runner(path) else {
        return;
    };
    if seen.insert(info.root.clone()) {
        out.push(RunnerCandidate {
            path: info.root.clone(),
            source: source.to_string(),
            info,
        });
    }
}

fn scan_nearby_dirs(search_dir: &Path, out: &mut Vec<RunnerCandidate>, seen: &mut BTreeSet<String>) {
    let absolute = lexical_absolute(search_dir);
    if !absolute.is_dir() {
        return;
    }
    add_candidate(out, seen, &absolute, "search folder");
    for pointer in ["runner-dir.txt", "game-dir.txt", "game_dir.txt"] {
        let pointer_path = absolute.join(pointer);
        if pointer_path.is_file() {
            if let Ok(raw) = fs::read_to_string(&pointer_path) {
                let target = unquote_pointer(&raw);
                if !target.is_empty() {
                    let target_path = PathBuf::from(&target);
                    let target_path = if target_path.is_absolute() {
                        target_path
                    } else {
                        absolute.join(target_path)
                    };
                    add_candidate(out, seen, &target_path, &format!("{pointer} pointer"));
                }
            }
        }
    }
    let Ok(entries) = fs::read_dir(&absolute) else {
        return;
    };
    let mut children: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).collect();
    children.sort();
    children.truncate(200);
    for child in children {
        if child.is_dir() {
            add_candidate(out, seen, &child, "nearby folder");
        }
    }
}

fn local_appdata_candidates() -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Ok(local) = env::var("LOCALAPPDATA") {
        if !local.trim().is_empty() {
            let base = PathBuf::from(local.trim());
            for rel in [
                "VISE",
                "vise",
                "Programs/VISE",
                "larp",
                "larp/mods",
                "vodka",
                "vodka/mods",
                "victory",
                "darner",
            ] {
                out.push(base.join(rel));
            }
        }
    }
    out
}

/// Detect valid runner candidates from explicit paths, config/env hints,
/// nearby folders, generic pointer files and `%LOCALAPPDATA%` locations.
/// Ambiguous results are never auto-picked by this function; callers should
/// use [`pick_runner`] or show the list to the user.
pub fn detect_runners(hints: &RunnerHints) -> Vec<RunnerCandidate> {
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    for path in &hints.explicit {
        add_candidate(&mut out, &mut seen, path, "explicit");
    }
    for var in ["EXTENDED_RADIOS_RUNNER_DIR", "VISE_RUNNER_DIR"] {
        if let Ok(value) = env::var(var) {
            if !value.trim().is_empty() {
                add_candidate(&mut out, &mut seen, Path::new(value.trim()), var);
            }
        }
    }
    if let Some(path) = &hints.config_runner_dir {
        add_candidate(&mut out, &mut seen, path, "config");
    }
    for dir in &hints.search_dirs {
        scan_nearby_dirs(dir, &mut out, &mut seen);
    }
    for path in local_appdata_candidates() {
        add_candidate(&mut out, &mut seen, &path, "local app data");
    }
    out
}

/// Choose a single runner; returns an error on zero or multiple candidates so
/// ambiguous targets are never silently selected.
pub fn pick_runner(hints: &RunnerHints) -> Result<RunnerCandidate> {
    let mut candidates = detect_runners(hints);
    if candidates.is_empty() {
        bail!("no VISE runner folder found; pass the runner folder explicitly");
    }
    if candidates.len() > 1 {
        let list = candidates
            .iter()
            .map(|candidate| format!("{} ({})", candidate.path, candidate.source))
            .collect::<Vec<_>>()
            .join(", ");
        bail!("multiple runner folders found; choose one explicitly: {list}");
    }
    Ok(candidates.remove(0))
}

pub fn runner_hints_from_config(config: &BuilderConfig) -> RunnerHints {
    RunnerHints {
        explicit: Vec::new(),
        search_dirs: Vec::new(),
        config_runner_dir: config
            .runner_dir
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(PathBuf::from),
    }
}

// ---------------------------------------------------------------------------
// Running process check (best effort; skips on non-Windows)
// ---------------------------------------------------------------------------

#[cfg(windows)]
fn process_names() -> Vec<String> {
    let mut command = std::process::Command::new("tasklist");
    command.args(["/fo", "csv", "/nh"]);
    crate::media::hide_console_window(&mut command);
    let Ok(output) = command.output() else {
        return Vec::new();
    };
    let text = String::from_utf8_lossy(&output.stdout);
    let mut names = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if !line.starts_with('"') {
            continue;
        }
        if let Some(end) = line[1..].find('"') {
            names.push(line[1..1 + end].to_lowercase());
        }
    }
    names
}

#[cfg(not(windows))]
fn process_names() -> Vec<String> {
    // Linux process checks are intentionally skipped.
    Vec::new()
}

fn conflicting_processes(runner_root: &Path, processes: &[String]) -> Vec<String> {
    let mut runner_exes = BTreeSet::new();
    if let Ok(entries) = fs::read_dir(runner_root) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_file()
                && path
                    .extension()
                    .and_then(|ext| ext.to_str())
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
            {
                if let Some(name) = path.file_name() {
                    runner_exes.insert(name.to_string_lossy().to_lowercase());
                }
            }
        }
    }
    let mut conflicts = Vec::new();
    for process in processes {
        let lower = process.to_lowercase();
        let generic = lower.starts_with("vise")
            || lower.starts_with("larp")
            || lower.starts_with("vodka")
            || lower.starts_with("victory")
            || lower.starts_with("darner")
            || lower.contains("vise_loader");
        if generic || runner_exes.contains(&lower) {
            if !conflicts.contains(&lower) {
                conflicts.push(lower);
            }
        }
    }
    conflicts
}

// ---------------------------------------------------------------------------
// Bundle validation and diff
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct BundleFile {
    rel: String,
    source: PathBuf,
    sha256: String,
    size: u64,
    is_ini: bool,
}

#[derive(Debug, Clone)]
struct BundleInfo {
    root: PathBuf,
    files: Vec<BundleFile>,
    manifest_sha256: Option<String>,
}

fn validate_relative_path(raw: &str) -> Result<String> {
    if raw.contains('\0') {
        bail!("unsafe path contains NUL: {raw:?}");
    }
    let normalized = raw.replace('\\', "/");
    if normalized.starts_with('/') || normalized.as_bytes().get(1) == Some(&b':') {
        bail!("absolute path is not allowed: {raw:?}");
    }
    let mut parts = Vec::new();
    for part in normalized.split('/') {
        match part {
            "" | "." => continue,
            ".." => bail!("path escapes its root: {raw:?}"),
            part if part.contains(':') => bail!("path contains a drive/stream component: {raw:?}"),
            part => parts.push(part),
        }
    }
    if parts.is_empty() {
        bail!("empty relative path");
    }
    Ok(parts.join("/"))
}

fn safe_target(root: &Path, rel: &str) -> Result<PathBuf> {
    let normalized = validate_relative_path(rel)?;
    let mut path = root.to_path_buf();
    for part in normalized.split('/') {
        path.push(part);
    }
    // Existing ancestors and the target itself must not be symlinks leaving
    // the runner root.
    let root_canonical = fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    let mut probe = root.to_path_buf();
    for part in normalized.split('/') {
        probe.push(part);
        if let Ok(meta) = fs::symlink_metadata(&probe) {
            if meta.file_type().is_symlink() {
                bail!("refusing to follow symlink in runner path: {}", probe.display());
            }
            if probe.exists() {
                let canonical = fs::canonicalize(&probe)
                    .with_context(|| format!("cannot resolve {}", probe.display()))?;
                if !canonical.starts_with(&root_canonical) {
                    bail!("path escapes runner folder: {}", probe.display());
                }
            }
        }
    }
    Ok(path)
}

fn collect_bundle(bundle_dir: &Path) -> Result<BundleInfo> {
    let absolute = lexical_absolute(bundle_dir);
    if !absolute.is_dir() {
        bail!("bundle folder not found: {}", absolute.display());
    }
    let root = fs::canonicalize(&absolute).unwrap_or(absolute);
    let top_manifest_path = root.join("manifest.json");
    if !top_manifest_path.is_file() {
        bail!("bundle manifest.json is missing: {}", top_manifest_path.display());
    }
    let top_manifest_raw = fs::read_to_string(&top_manifest_path)
        .with_context(|| format!("cannot read {}", top_manifest_path.display()))?;
    let top_manifest: Value = serde_json::from_str(&top_manifest_raw)
        .map_err(|err| anyhow!("invalid bundle manifest.json: {err}"))?;
    let Some(top_obj) = top_manifest.as_object() else {
        bail!("bundle manifest.json must contain a JSON object");
    };
    let stations = top_obj
        .get("stations")
        .and_then(Value::as_array)
        .ok_or_else(|| anyhow!("bundle manifest.json is missing stations"))?;
    if stations.is_empty() {
        bail!("bundle manifest.json contains no stations");
    }
    let songs = top_obj
        .get("songs")
        .and_then(Value::as_array)
        .ok_or_else(|| anyhow!("bundle manifest.json is missing songs"))?;
    for station in stations {
        let folder = station
            .get("folder")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow!("bundle manifest station is missing folder"))?;
        validate_relative_path(folder)
            .with_context(|| format!("unsafe station folder in manifest: {folder:?}"))?;
    }
    for song in songs {
        let name = song
            .get("name")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow!("bundle manifest song is missing name"))?;
        validate_relative_path(name)
            .with_context(|| format!("unsafe song name in manifest: {name:?}"))?;
        let folder = song
            .get("station_folder")
            .or_else(|| song.get("stationFolder"))
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow!("bundle manifest song {name:?} is missing station_folder"))?;
        validate_relative_path(folder)
            .with_context(|| format!("unsafe station folder in manifest: {folder:?}"))?;
        let awc_rel = format!("{PLUGIN_BUNDLE_DIR}/{folder}/{name}.awc");
        let awc_path = safe_target(&root, &awc_rel)?;
        if !awc_path.is_file() {
            bail!("bundle is missing custom song file {awc_rel}");
        }
    }

    let native_manifest_path = root.join(PLUGIN_BUNDLE_DIR).join("manifest.json");
    if native_manifest_path.is_file() {
        let raw = fs::read_to_string(&native_manifest_path)
            .with_context(|| format!("cannot read {}", native_manifest_path.display()))?;
        let native: Value = serde_json::from_str(&raw)
            .map_err(|err| anyhow!("invalid native bundle manifest: {err}"))?;
        if let Some(count) = native.get("count").and_then(Value::as_u64) {
            if count as usize != songs.len() {
                bail!(
                    "native manifest count {count} differs from top-level manifest songs {}",
                    songs.len()
                );
            }
        }
        if let Some(family86) = native.get("family86").and_then(Value::as_object) {
            if let Some(expected) = family86.get("sha256").and_then(Value::as_str) {
                let path = root.join(PLUGIN_BUNDLE_DIR).join("family86.bin");
                let got = sha256_file(&path)
                    .with_context(|| format!("bundle family86.bin missing at {}", path.display()))?;
                if !got.eq_ignore_ascii_case(expected) {
                    bail!("bundle family86.bin SHA-256 does not match native manifest");
                }
            }
        }
        if let Some(family166) = native.get("family166").and_then(Value::as_object) {
            if let Some(expected) = family166.get("sha256").and_then(Value::as_str) {
                let path = root.join(PLUGIN_BUNDLE_DIR).join("family166.bin");
                let got = sha256_file(&path)
                    .with_context(|| format!("bundle family166.bin missing at {}", path.display()))?;
                if !got.eq_ignore_ascii_case(expected) {
                    bail!("bundle family166.bin SHA-256 does not match native manifest");
                }
            }
        }
    } else {
        bail!(
            "bundle native manifest is missing: {}",
            native_manifest_path.display()
        );
    }

    for required in [
        PLUGIN_ASI,
        PLUGIN_INI,
        &format!("{PLUGIN_BUNDLE_DIR}/manifest.json"),
        &format!("{PLUGIN_BUNDLE_DIR}/index.bin"),
        &format!("{PLUGIN_BUNDLE_DIR}/family86.bin"),
        &format!("{PLUGIN_BUNDLE_DIR}/family166.bin"),
    ] {
        let path = safe_target(&root, required)?;
        if !path.is_file() {
            bail!("bundle is missing required file {required}");
        }
    }
    let asi_path = safe_target(&root, PLUGIN_ASI)?;
    if fs::metadata(&asi_path)?.len() == 0 {
        bail!("bundle plugin {PLUGIN_ASI} is empty");
    }

    let plugins_root = safe_target(&root, "plugins")?;
    let mut files = Vec::new();
    collect_plugin_files(&root, &plugins_root, &mut files)?;
    files.sort_by(|a, b| a.rel.cmp(&b.rel));
    if !files.iter().any(|file| file.rel == PLUGIN_ASI) {
        bail!("bundle does not contain {PLUGIN_ASI}");
    }
    if !files.iter().any(|file| file.rel == PLUGIN_INI) {
        bail!("bundle does not contain {PLUGIN_INI}");
    }
    let manifest_sha = sha256_file(&top_manifest_path).ok();
    Ok(BundleInfo {
        root,
        files,
        manifest_sha256: manifest_sha,
    })
}

fn collect_plugin_files(root: &Path, dir: &Path, out: &mut Vec<BundleFile>) -> Result<()> {
    let mut entries: Vec<PathBuf> = fs::read_dir(dir)
        .with_context(|| format!("cannot read bundle folder {}", dir.display()))?
        .flatten()
        .map(|entry| entry.path())
        .collect();
    entries.sort();
    for path in entries {
        let meta = fs::symlink_metadata(&path)
            .with_context(|| format!("cannot stat bundle file {}", path.display()))?;
        if meta.file_type().is_symlink() {
            bail!("bundle contains a symlink: {}", path.display());
        }
        let rel = path
            .strip_prefix(root)
            .map(|value| value.components().filter_map(|c| match c {
                Component::Normal(text) => Some(text.to_string_lossy().into_owned()),
                _ => None,
            }).collect::<Vec<_>>().join("/"))
            .unwrap_or_default();
        let rel = validate_relative_path(&rel)?;
        if meta.is_dir() {
            collect_plugin_files(root, &path, out)?;
        } else if meta.is_file() {
            let sha256 = sha256_file(&path)?;
            out.push(BundleFile {
                is_ini: rel == PLUGIN_INI,
                rel,
                source: path,
                sha256,
                size: meta.len(),
            });
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// INI editing helpers
// ---------------------------------------------------------------------------

fn strip_ini_comment(line: &str) -> &str {
    match line.find([';', '#']) {
        Some(index) => &line[..index],
        None => line,
    }
}

fn ini_section_key(line: &str) -> Option<(String, String)> {
    let content = strip_ini_comment(line);
    let (key, value) = content.split_once('=')?;
    Some((
        key.trim().to_ascii_lowercase(),
        value.trim().to_string(),
    ))
}

fn read_ini_prefix(text: &str) -> Option<String> {
    let mut prefix = None;
    let mut marker_enabled = true;
    for line in text.lines() {
        let Some((key, value)) = ini_section_key(line) else {
            continue;
        };
        let cleaned = {
            let trimmed = value.trim();
            let unquoted = trimmed
                .strip_prefix('"')
                .and_then(|v| v.strip_suffix('"'))
                .or_else(|| trimmed.strip_prefix('\'').and_then(|v| v.strip_suffix('\'')))
                .unwrap_or(trimmed);
            unquoted.to_string()
        };
        if key == "ui_custom_song_marker" {
            let lower = cleaned.to_ascii_lowercase();
            marker_enabled = !(lower == "off" || lower == "false" || lower == "no" || lower == "0");
        } else if key == "ui_custom_song_prefix" || key == "custom_song_prefix" {
            let lower = cleaned.to_ascii_lowercase();
            let off = lower.is_empty()
                || lower == "off"
                || lower == "false"
                || lower == "no"
                || lower == "0"
                || lower == "none";
            prefix = Some(if off { String::new() } else { cleaned });
        }
    }
    prefix.map(|value| if marker_enabled { value } else { String::new() })
}

/// Replace or insert `custom_song_prefix` under `[ui]` in true plugin INI
/// style (the plugin parses any `key = value` line, sections are comments).
fn set_ini_prefix(text: &str, prefix: &str) -> String {
    let replacement = format!("custom_song_prefix = {prefix}");
    let mut lines: Vec<String> = text.lines().map(str::to_string).collect();
    let mut replaced = false;
    for line in &mut lines {
        if let Some((key, _)) = ini_section_key(line) {
            if key == "custom_song_prefix" || key == "ui_custom_song_prefix" {
                *line = replacement.clone();
                replaced = true;
                break;
            }
        }
    }
    if !replaced {
        if let Some(ui_index) = lines.iter().position(|line| {
            strip_ini_comment(line).trim().eq_ignore_ascii_case("[ui]")
        }) {
            lines.insert(ui_index + 1, replacement);
        } else {
            lines.push("[ui]".to_string());
            lines.push(replacement);
        }
    }
    let mut out = lines.join("\n");
    if !out.ends_with('\n') {
        out.push('\n');
    }
    out
}

fn parse_vise_flag(text: &str) -> Option<bool> {
    let mut value = None;
    for line in text.lines() {
        let Some((key, raw)) = ini_section_key(line) else {
            continue;
        };
        if key == "enable_plugin_watch" {
            let lower = raw.trim().trim_matches(['"', '\'']).to_ascii_lowercase();
            value = Some(matches!(lower.as_str(), "true" | "1" | "yes" | "on"));
        }
    }
    value
}

fn set_vise_plugin_watch_false(text: &str) -> String {
    let mut lines: Vec<String> = text.lines().map(str::to_string).collect();
    let mut changed = false;
    for line in &mut lines {
        if let Some((key, _)) = ini_section_key(line) {
            if key == "enable_plugin_watch" {
                let indent: String = line.chars().take_while(|c| c.is_whitespace()).collect();
                *line = format!("{indent}enable_plugin_watch = false");
                changed = true;
                break;
            }
        }
    }
    if !changed {
        lines.push("enable_plugin_watch = false".to_string());
    }
    let mut out = lines.join("\n");
    if !out.ends_with('\n') {
        out.push('\n');
    }
    out
}

// ---------------------------------------------------------------------------
// Public preview / install types
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default)]
pub struct InstallOptions {
    /// If false, refuse to install when a runner/game process seems running.
    pub allow_running: bool,
    /// Explicit consent to set `enable_plugin_watch = false` in vise.ini.
    pub fix_vise_ini: bool,
    /// Explicit title prefix override. `Some("")` disables the prefix.
    /// `None` preserves the existing runner INI's prefix.
    pub custom_song_prefix: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ViseIniPlan {
    pub path: Option<String>,
    pub present: bool,
    pub enable_plugin_watch: Option<bool>,
    pub will_modify: bool,
    pub status: String,
    pub warning: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstallFileDiff {
    pub relative_path: String,
    pub target_path: String,
    pub action: String,
    pub bundle_sha256: Option<String>,
    pub existing_sha256: Option<String>,
    pub size: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstallPlan {
    pub format: String,
    pub bundle_dir: String,
    pub runner_dir: String,
    pub runner_description: String,
    pub files: Vec<InstallFileDiff>,
    pub add_count: usize,
    pub replace_count: usize,
    pub unchanged_count: usize,
    pub remove_count: usize,
    pub custom_song_prefix: Option<String>,
    pub custom_song_prefix_preserved: bool,
    pub prefix_override: bool,
    pub vise_ini: ViseIniPlan,
    pub running_processes: Vec<String>,
    pub backup_dir: Option<String>,
    pub existing_install: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstalledFile {
    pub sha256: String,
    pub size: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstallState {
    pub format: String,
    pub installed_at: String,
    pub runner_dir: String,
    pub bundle_dir: String,
    pub bundle_manifest_sha256: Option<String>,
    pub backup_dir: String,
    pub installed: BTreeMap<String, InstalledFile>,
    pub removed: Vec<String>,
    pub prefix: Option<String>,
    pub prefix_preserved: bool,
    pub vise_ini_changed: bool,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupFile {
    pub relative_path: String,
    pub existed: bool,
    pub size: Option<u64>,
    pub sha256: Option<String>,
    pub backup_file: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupManifest {
    pub format: String,
    pub created_at: String,
    pub runner_dir: String,
    pub bundle_dir: String,
    pub files: Vec<BackupFile>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstallReport {
    pub format: String,
    pub success: bool,
    pub bundle_dir: String,
    pub runner_dir: String,
    pub backup_dir: String,
    pub state_path: String,
    pub added: usize,
    pub replaced: usize,
    pub removed: usize,
    pub unchanged: usize,
    pub verified_files: usize,
    pub prefix: Option<String>,
    pub prefix_preserved: bool,
    pub vise_ini: ViseIniPlan,
    pub running_processes: Vec<String>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RollbackReport {
    pub success: bool,
    pub action: String,
    pub runner_dir: String,
    pub backup_dir: String,
    pub restored_files: usize,
    pub removed_files: usize,
    pub removed_state: bool,
    pub warnings: Vec<String>,
}

fn install_state_path(data_dir: &Path) -> PathBuf {
    data_dir.join(INSTALL_STATE_DIR).join(INSTALL_STATE_NAME)
}

pub fn load_install_state(data_dir: &Path) -> Result<Option<InstallState>> {
    let path = install_state_path(data_dir);
    if !path.is_file() {
        return Ok(None);
    }
    let raw = fs::read_to_string(&path)
        .with_context(|| format!("cannot read install state {}", path.display()))?;
    let state: InstallState = serde_json::from_str(&raw)
        .map_err(|err| anyhow!("cannot parse install state {}: {err}", path.display()))?;
    if state.format != INSTALL_STATE_FORMAT {
        bail!(
            "unsupported install state format {:?} in {}",
            state.format,
            path.display()
        );
    }
    Ok(Some(state))
}

fn atomic_write_bytes(path: &Path, data: &[u8]) -> Result<()> {
    let Some(name) = path.file_name() else {
        bail!("path must name a file: {}", path.display());
    };
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)
        .with_context(|| format!("cannot create directory {}", parent.display()))?;
    let temp = parent.join(format!(
        ".{}.{}.{}.tmp",
        name.to_string_lossy(),
        std::process::id(),
        chrono::Local::now().timestamp_nanos_opt().unwrap_or(0)
    ));
    {
        let mut file =
            File::create(&temp).with_context(|| format!("cannot create {}", temp.display()))?;
        file.write_all(data)
            .with_context(|| format!("cannot write {}", temp.display()))?;
        let _ = file.sync_all();
    }
    if fs::rename(&temp, path).is_err() {
        if path.exists() {
            let _ = fs::remove_file(path);
        }
        fs::rename(&temp, path).with_context(|| format!("cannot replace {}", path.display()))?;
    }
    Ok(())
}

fn atomic_copy_file(source: &Path, target: &Path) -> Result<()> {
    let Some(name) = target.file_name() else {
        bail!("target path must name a file: {}", target.display());
    };
    let parent = target.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)
        .with_context(|| format!("cannot create directory {}", parent.display()))?;
    let temp = parent.join(format!(
        ".{}.{}.{}.tmp",
        name.to_string_lossy(),
        std::process::id(),
        chrono::Local::now().timestamp_nanos_opt().unwrap_or(0)
    ));
    {
        let mut src =
            File::open(source).with_context(|| format!("cannot open {}", source.display()))?;
        let mut dst =
            File::create(&temp).with_context(|| format!("cannot create {}", temp.display()))?;
        std::io::copy(&mut src, &mut dst)
            .with_context(|| format!("cannot copy {} to {}", source.display(), temp.display()))?;
        let _ = dst.sync_all();
    }
    if fs::rename(&temp, target).is_err() {
        if target.exists() {
            let _ = fs::remove_file(target);
        }
        if let Err(err) = fs::rename(&temp, target) {
            let _ = fs::remove_file(&temp);
            // Per-file fallback: direct copy.
            fs::copy(source, target).with_context(|| {
                format!(
                    "cannot move staged file into {} (rename error: {err})",
                    target.display()
                )
            })?;
        }
    }
    Ok(())
}

struct PreparedInstall {
    bundle: BundleInfo,
    runner: RunnerInfo,
    runner_root: PathBuf,
    options: InstallOptions,
    ini_override: Option<Vec<u8>>,
    effective_files: Vec<BundleFile>,
    prefix: Option<String>,
    prefix_preserved: bool,
    vise_plan: ViseIniPlan,
    vise_new_text: Option<String>,
    diffs: Vec<InstallFileDiff>,
    remove_files: Vec<String>,
    running_processes: Vec<String>,
    existing_install: bool,
}

fn bundle_ini_text(bundle: &BundleInfo) -> Result<String> {
    let path = bundle.root.join(PLUGIN_INI);
    fs::read_to_string(&path).with_context(|| format!("cannot read {}", path.display()))
}

fn plan_vise_ini(
    runner_root: &Path,
    fix_vise_ini: bool,
) -> Result<(ViseIniPlan, Option<String>)> {
    let path = runner_root.join("vise.ini");
    if !path.is_file() {
        let plan = ViseIniPlan {
            path: Some(path.to_string_lossy().into_owned()),
            present: false,
            enable_plugin_watch: None,
            will_modify: false,
            status: "missing".to_string(),
            warning: Some(
                "vise.ini not found; ensure enable_plugin_watch = false manually".to_string(),
            ),
        };
        return Ok((plan, None));
    }
    let raw = fs::read_to_string(&path)
        .with_context(|| format!("cannot read {}", path.display()))?;
    let value = parse_vise_flag(&raw);
    let (will_modify, status, warning, new_text) = match value {
        Some(false) => (
            false,
            "ok",
            None,
            None,
        ),
        Some(true) if fix_vise_ini => (
            true,
            "fixed",
            None,
            Some(set_vise_plugin_watch_false(&raw)),
        ),
        Some(true) => (
            false,
            "enabled_requires_consent",
            Some(
                "vise.ini has enable_plugin_watch = true; pass fix_vise_ini/--fix-vise-ini to set it to false"
                    .to_string(),
            ),
            None,
        ),
        None if fix_vise_ini => (
            true,
            "inserted",
            None,
            Some(set_vise_plugin_watch_false(&raw)),
        ),
        None => (
            false,
            "missing_key",
            Some(
                "vise.ini does not set enable_plugin_watch = false; set it manually or pass fix_vise_ini"
                    .to_string(),
            ),
            None,
        ),
    };
    let plan = ViseIniPlan {
        path: Some(path.to_string_lossy().into_owned()),
        present: true,
        enable_plugin_watch: value,
        will_modify,
        status: status.to_string(),
        warning,
    };
    Ok((plan, new_text))
}

fn prepare_install(
    bundle_dir: &Path,
    runner_dir: &Path,
    data_dir: &Path,
    options: &InstallOptions,
) -> Result<PreparedInstall> {
    let bundle = collect_bundle(bundle_dir)?;
    let runner = validate_runner(runner_dir)?;
    let runner_root = PathBuf::from(&runner.root);
    let existing_state = load_install_state(data_dir)?;
    let existing_install = existing_state.is_some();

    let bundle_ini = bundle_ini_text(&bundle)?;
    let existing_ini_path = safe_target(&runner_root, PLUGIN_INI)?;
    let existing_ini = if existing_ini_path.is_file() {
        Some(
            fs::read_to_string(&existing_ini_path).with_context(|| {
                format!("cannot read existing {}", existing_ini_path.display())
            })?,
        )
    } else {
        None
    };
    let existing_prefix = existing_ini.as_deref().and_then(read_ini_prefix);
    let bundle_prefix = read_ini_prefix(&bundle_ini);
    let (prefix, prefix_preserved, ini_override) = match &options.custom_song_prefix {
        Some(value) => (
            Some(value.clone()),
            false,
            Some(set_ini_prefix(&bundle_ini, value).into_bytes()),
        ),
        None => match existing_prefix {
            Some(value) => (
                Some(value.clone()),
                true,
                Some(set_ini_prefix(&bundle_ini, &value).into_bytes()),
            ),
            None => (bundle_prefix, false, None),
        },
    };

    let mut effective_files = bundle.files.clone();
    if let Some(content) = &ini_override {
        let sha = {
            let mut hasher = Sha256::new();
            hasher.update(content);
            hex::encode(hasher.finalize())
        };
        for file in effective_files.iter_mut() {
            if file.is_ini {
                file.sha256 = sha.clone();
                file.size = content.len() as u64;
            }
        }
    }

    let (vise_plan, vise_new_text) = plan_vise_ini(&runner_root, options.fix_vise_ini)?;
    let processes = process_names();
    let running_processes = conflicting_processes(&runner_root, &processes);

    let mut diffs = Vec::new();
    let bundle_rels: BTreeSet<&str> = effective_files.iter().map(|file| file.rel.as_str()).collect();
    for file in &effective_files {
        let target = safe_target(&runner_root, &file.rel)?;
        let (action, existing_sha, existing_size) = if target.is_file() {
            let sha = sha256_file(&target)?;
            if sha.eq_ignore_ascii_case(&file.sha256) {
                ("unchanged", Some(sha), Some(fs::metadata(&target)?.len()))
            } else {
                ("replace", Some(sha), Some(fs::metadata(&target)?.len()))
            }
        } else if target.exists() {
            bail!(
                "install target exists but is not a regular file: {}",
                target.display()
            );
        } else {
            ("add", None, None)
        };
        diffs.push(InstallFileDiff {
            relative_path: file.rel.clone(),
            target_path: target.to_string_lossy().into_owned(),
            action: action.to_string(),
            bundle_sha256: Some(file.sha256.clone()),
            existing_sha256: existing_sha,
            size: Some(file.size).or(existing_size),
        });
    }
    let mut remove_files = Vec::new();
    if let Some(state) = &existing_state {
        for rel in state.installed.keys() {
            if !bundle_rels.contains(rel.as_str()) {
                let target = safe_target(&runner_root, rel)?;
                if target.is_file() {
                    remove_files.push(rel.clone());
                    diffs.push(InstallFileDiff {
                        relative_path: rel.clone(),
                        target_path: target.to_string_lossy().into_owned(),
                        action: "remove".to_string(),
                        bundle_sha256: None,
                        existing_sha256: sha256_file(&target).ok(),
                        size: fs::metadata(&target).ok().map(|meta| meta.len()),
                    });
                }
            }
        }
    }
    remove_files.sort();
    diffs.sort_by(|a, b| a.relative_path.cmp(&b.relative_path));

    Ok(PreparedInstall {
        bundle,
        runner,
        runner_root,
        options: options.clone(),
        ini_override,
        effective_files,
        prefix,
        prefix_preserved,
        vise_plan,
        vise_new_text,
        diffs,
        remove_files,
        running_processes,
        existing_install,
    })
}

impl PreparedInstall {
    fn to_plan(&self) -> InstallPlan {
        InstallPlan {
            format: "extended-radios.install-plan/1".to_string(),
            bundle_dir: self.bundle.root.to_string_lossy().into_owned(),
            runner_dir: self.runner_root.to_string_lossy().into_owned(),
            runner_description: self.runner.description.clone(),
            files: self.diffs.clone(),
            add_count: self.diffs.iter().filter(|d| d.action == "add").count(),
            replace_count: self.diffs.iter().filter(|d| d.action == "replace").count(),
            unchanged_count: self.diffs.iter().filter(|d| d.action == "unchanged").count(),
            remove_count: self.diffs.iter().filter(|d| d.action == "remove").count(),
            custom_song_prefix: self.prefix.clone(),
            custom_song_prefix_preserved: self.prefix_preserved,
            prefix_override: self.options.custom_song_prefix.is_some(),
            vise_ini: self.vise_plan.clone(),
            running_processes: self.running_processes.clone(),
            backup_dir: None,
            existing_install: self.existing_install,
        }
    }
}

/// Preview a bundle install (file diff, prefix preservation, vise.ini status)
/// without modifying any files.
pub fn preview_install(
    bundle_dir: &Path,
    runner_dir: &Path,
    data_dir: &Path,
    options: &InstallOptions,
) -> Result<InstallPlan> {
    let prepared = prepare_install(bundle_dir, runner_dir, data_dir, options)?;
    Ok(prepared.to_plan())
}

fn backup_timestamp_dir(data_dir: &Path) -> PathBuf {
    let base = data_dir.join("backups");
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S").to_string();
    let mut candidate = base.join(&stamp);
    let mut n = 2usize;
    while candidate.exists() {
        candidate = base.join(format!("{stamp}-{n}"));
        n += 1;
    }
    candidate
}

fn prune_empty_parents(path: &Path, stop: &Path) {
    let mut current = path.parent().map(Path::to_path_buf);
    while let Some(dir) = current {
        if dir == stop || !dir.starts_with(stop) {
            break;
        }
        if fs::remove_dir(&dir).is_err() {
            break;
        }
        current = dir.parent().map(Path::to_path_buf);
    }
}

fn restore_backups_after_failure(
    runner_root: &Path,
    backup_dir: &Path,
    backup: &BackupManifest,
    created_targets: &[String],
) {
    for rel in created_targets {
        if !backup.files.iter().any(|file| file.relative_path == *rel && file.existed) {
            if let Ok(target) = safe_target(runner_root, rel) {
                let _ = fs::remove_file(&target);
                prune_empty_parents(&target, runner_root);
            }
        }
    }
    for entry in &backup.files {
        if !entry.existed {
            continue;
        }
        if let (Some(backup_file), Ok(target)) = (&entry.backup_file, safe_target(runner_root, &entry.relative_path)) {
            let source = backup_dir.join(backup_file);
            if source.is_file() {
                let _ = atomic_copy_file(&source, &target);
            }
        }
    }
}

/// Install a built bundle into a validated runner folder with backups, prefix
/// preservation, optional vise.ini consent handling, hash verification and
/// persisted state.
pub fn install_bundle(
    bundle_dir: &Path,
    runner_dir: &Path,
    data_dir: &Path,
    options: &InstallOptions,
) -> Result<InstallReport> {
    let prepared = prepare_install(bundle_dir, runner_dir, data_dir, options)?;
    let mut warnings = Vec::new();
    if !prepared.running_processes.is_empty() {
        let names = prepared.running_processes.join(", ");
        if !options.allow_running {
            bail!("game/runner process appears to be running ({names}); close it first");
        }
        warnings.push(format!(
            "installed while process appears to be running ({names}); some files may be in use"
        ));
    }
    if let Some(warning) = &prepared.vise_plan.warning {
        warnings.push(warning.clone());
    }
    if prepared.runner_root.join(PLUGIN_ASI).exists() && !prepared.existing_install {
        warnings.push(
            "existing extended-radios plugin files were found without install state; replaced files are backed up"
                .to_string(),
        );
    }

    let backup_dir = backup_timestamp_dir(data_dir);
    fs::create_dir_all(&backup_dir)
        .with_context(|| format!("cannot create backup folder {}", backup_dir.display()))?;

    // Record every pre-existing target file so rollback/uninstall can
    // distinguish new files from files that existed before this install.
    // Files being replaced/removed (or vise.ini being edited) are copied into
    // the backup folder; unchanged pre-existing files only need metadata.
    let mut backup_files = Vec::new();
    let mut backup_rels: BTreeSet<String> = BTreeSet::new();
    let mut copy_rels: BTreeSet<String> = prepared
        .diffs
        .iter()
        .filter(|diff| diff.action == "replace" || diff.action == "remove")
        .map(|diff| diff.relative_path.clone())
        .collect();
    if prepared.vise_plan.will_modify {
        copy_rels.insert("vise.ini".to_string());
    }
    let mut to_backup: Vec<String> = prepared
        .effective_files
        .iter()
        .map(|file| file.rel.clone())
        .filter(|rel| {
            safe_target(&prepared.runner_root, rel)
                .map(|target| target.is_file())
                .unwrap_or(false)
        })
        .collect();
    to_backup.extend(copy_rels.iter().cloned());
    to_backup.sort();
    to_backup.dedup();
    for rel in &to_backup {
        if !backup_rels.insert(rel.clone()) {
            continue;
        }
        let target = safe_target(&prepared.runner_root, rel)?;
        if target.is_file() {
            let copy_backup = copy_rels.contains(rel);
            let backup_file = if copy_backup {
                let validated = validate_relative_path(rel)?;
                let dest = backup_dir.join(&validated);
                if let Some(parent) = dest.parent() {
                    fs::create_dir_all(parent)
                        .with_context(|| format!("cannot create backup folder {}", parent.display()))?;
                }
                fs::copy(&target, &dest).with_context(|| {
                    format!("cannot back up {} to {}", target.display(), dest.display())
                })?;
                Some(validated)
            } else {
                None
            };
            backup_files.push(BackupFile {
                relative_path: rel.clone(),
                existed: true,
                size: Some(fs::metadata(&target)?.len()),
                sha256: Some(sha256_file(&target)?),
                backup_file,
            });
        } else {
            backup_files.push(BackupFile {
                relative_path: rel.clone(),
                existed: false,
                size: None,
                sha256: None,
                backup_file: None,
            });
        }
    }
    let backup_manifest = BackupManifest {
        format: BACKUP_FORMAT.to_string(),
        created_at: chrono::Utc::now().to_rfc3339(),
        runner_dir: prepared.runner_root.to_string_lossy().into_owned(),
        bundle_dir: prepared.bundle.root.to_string_lossy().into_owned(),
        files: backup_files,
    };
    atomic_write_bytes(
        &backup_dir.join(BACKUP_MANIFEST_NAME),
        (serde_json::to_string_pretty(&backup_manifest)? + "\n").as_bytes(),
    )?;

    let mut created_targets: Vec<String> = Vec::new();
    let mut installed = BTreeMap::new();
    let copy_result: Result<()> = (|| {
        for file in &prepared.effective_files {
            let target = safe_target(&prepared.runner_root, &file.rel)?;
            let should_write = prepared.diffs.iter().any(|diff| {
                diff.relative_path == file.rel && diff.action != "unchanged"
            });
            if should_write {
                match &prepared.ini_override {
                    Some(content) if file.is_ini => {
                        atomic_write_bytes(&target, content)?;
                    }
                    _ => atomic_copy_file(&file.source, &target)?,
                }
                created_targets.push(file.rel.clone());
            }
            installed.insert(
                file.rel.clone(),
                InstalledFile {
                    sha256: file.sha256.clone(),
                    size: file.size,
                },
            );
        }
        // Remove stale installed files after replacements are in place.
        for rel in &prepared.remove_files {
            let target = safe_target(&prepared.runner_root, rel)?;
            if target.is_file() {
                fs::remove_file(&target)
                    .with_context(|| format!("cannot remove old installed file {}", target.display()))?;
            }
            prune_empty_parents(&target, &prepared.runner_root);
        }
        // Edit vise.ini only with explicit consent.
        if prepared.vise_plan.will_modify {
            if let Some(text) = &prepared.vise_new_text {
                let path = prepared.runner_root.join("vise.ini");
                atomic_write_bytes(&path, text.as_bytes())?;
            }
        }
        // Verify every installed file against the bundle manifest hashes.
        for file in &prepared.effective_files {
            let target = safe_target(&prepared.runner_root, &file.rel)?;
            let got = sha256_file(&target)
                .with_context(|| format!("cannot verify installed file {}", target.display()))?;
            if !got.eq_ignore_ascii_case(&file.sha256) {
                bail!(
                    "installed file hash mismatch for {}: got {got}, expected {}",
                    file.rel,
                    file.sha256
                );
            }
        }
        Ok(())
    })();
    if let Err(err) = copy_result {
        restore_backups_after_failure(
            &prepared.runner_root,
            &backup_dir,
            &backup_manifest,
            &created_targets,
        );
        return Err(err).context("install failed; previous files were restored from backup");
    }

    let state = InstallState {
        format: INSTALL_STATE_FORMAT.to_string(),
        installed_at: chrono::Utc::now().to_rfc3339(),
        runner_dir: prepared.runner_root.to_string_lossy().into_owned(),
        bundle_dir: prepared.bundle.root.to_string_lossy().into_owned(),
        bundle_manifest_sha256: prepared.bundle.manifest_sha256.clone(),
        backup_dir: backup_dir.to_string_lossy().into_owned(),
        installed,
        removed: prepared.remove_files.clone(),
        prefix: prepared.prefix.clone(),
        prefix_preserved: prepared.prefix_preserved,
        vise_ini_changed: prepared.vise_plan.will_modify,
        warnings: warnings.clone(),
    };
    let state_path = install_state_path(data_dir);
    let state_text = serde_json::to_string_pretty(&state)? + "\n";
    atomic_write_bytes(&state_path, state_text.as_bytes())?;

    let add_count = prepared.diffs.iter().filter(|d| d.action == "add").count();
    let replace_count = prepared.diffs.iter().filter(|d| d.action == "replace").count();
    let unchanged_count = prepared.diffs.iter().filter(|d| d.action == "unchanged").count();
    Ok(InstallReport {
        format: "extended-radios.install-report/1".to_string(),
        success: true,
        bundle_dir: prepared.bundle.root.to_string_lossy().into_owned(),
        runner_dir: prepared.runner_root.to_string_lossy().into_owned(),
        backup_dir: backup_dir.to_string_lossy().into_owned(),
        state_path: state_path.to_string_lossy().into_owned(),
        added: add_count,
        replaced: replace_count,
        removed: prepared.remove_files.len(),
        unchanged: unchanged_count,
        verified_files: prepared.effective_files.len(),
        prefix: prepared.prefix.clone(),
        prefix_preserved: prepared.prefix_preserved,
        vise_ini: prepared.vise_plan.clone(),
        running_processes: prepared.running_processes.clone(),
        warnings,
    })
}

fn restore_from_state(data_dir: &Path, action: &str) -> Result<RollbackReport> {
    let Some(state) = load_install_state(data_dir)? else {
        bail!("no install state found under {}", data_dir.display());
    };
    let runner_root = PathBuf::from(&state.runner_dir);
    if !runner_root.is_dir() {
        bail!("installed runner folder not found: {}", runner_root.display());
    }
    let runner_root = fs::canonicalize(&runner_root).unwrap_or(runner_root);
    let backup_dir = PathBuf::from(&state.backup_dir);
    let manifest_path = backup_dir.join(BACKUP_MANIFEST_NAME);
    let backup: BackupManifest = {
        let raw = fs::read_to_string(&manifest_path)
            .with_context(|| format!("cannot read backup manifest {}", manifest_path.display()))?;
        serde_json::from_str(&raw)
            .map_err(|err| anyhow!("cannot parse backup manifest {}: {err}", manifest_path.display()))?
    };
    let mut warnings = Vec::new();
    let mut removed_files = 0usize;
    let backed_up: BTreeSet<&str> = backup
        .files
        .iter()
        .filter(|file| file.existed)
        .map(|file| file.relative_path.as_str())
        .collect();
    // Remove files we added that have no previous version to restore.
    for rel in state.installed.keys() {
        if backed_up.contains(rel.as_str()) {
            continue;
        }
        let target = safe_target(&runner_root, rel)?;
        if target.is_file() {
            fs::remove_file(&target)
                .with_context(|| format!("cannot remove installed file {}", target.display()))?;
            removed_files += 1;
            prune_empty_parents(&target, &runner_root);
        }
    }
    // Restore every backed-up file, including stale files removed by install.
    let mut restored_files = 0usize;
    for entry in &backup.files {
        if !entry.existed {
            continue;
        }
        let Some(backup_file) = &entry.backup_file else {
            continue;
        };
        let source = backup_dir.join(backup_file);
        if !source.is_file() {
            warnings.push(format!(
                "backup file missing for {}: {}",
                entry.relative_path,
                source.display()
            ));
            continue;
        }
        let target = safe_target(&runner_root, &entry.relative_path)?;
        atomic_copy_file(&source, &target)?;
        restored_files += 1;
    }
    let state_path = install_state_path(data_dir);
    let removed_state = if state_path.is_file() {
        fs::remove_file(&state_path)
            .with_context(|| format!("cannot remove install state {}", state_path.display()))?;
        let _ = fs::remove_dir(state_path.parent().unwrap_or(data_dir));
        true
    } else {
        false
    };
    Ok(RollbackReport {
        success: true,
        action: action.to_string(),
        runner_dir: runner_root.to_string_lossy().into_owned(),
        backup_dir: state.backup_dir,
        restored_files,
        removed_files,
        removed_state,
        warnings,
    })
}

/// Restore backups and remove installed files, clearing install state.
pub fn rollback_install(data_dir: &Path) -> Result<RollbackReport> {
    restore_from_state(data_dir, "rollback")
}

/// Remove the installed bundle (and restore any files replaced/removed during
/// install), clearing install state.
pub fn uninstall(data_dir: &Path) -> Result<RollbackReport> {
    restore_from_state(data_dir, "uninstall")
}

/// Zip a built bundle folder (top-level manifest/report/README plus the
/// `plugins/` tree; a `build/` debug folder is excluded). Written atomically.
pub fn export_bundle_zip(bundle_dir: &Path, zip_path: &Path) -> Result<PathBuf> {
    let absolute = lexical_absolute(bundle_dir);
    if !absolute.is_dir() {
        bail!("bundle folder not found: {}", absolute.display());
    }
    let root = fs::canonicalize(&absolute).unwrap_or(absolute);
    // Validate bundle structure before export.
    let _ = collect_bundle(&root)?;
    let zip_absolute = lexical_absolute(zip_path);
    if let Some(parent) = zip_absolute.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("cannot create directory {}", parent.display()))?;
    }
    let temp = zip_absolute.with_extension(format!(
        "{}.{}.tmp",
        zip_absolute
            .extension()
            .and_then(|ext| ext.to_str())
            .unwrap_or("zip"),
        std::process::id()
    ));
    {
        let file = File::create(&temp)
            .with_context(|| format!("cannot create zip {}", temp.display()))?;
        let mut writer = zip::ZipWriter::new(file);
        let mut entries: Vec<(String, PathBuf)> = Vec::new();
        collect_export_files(&root, &root, &mut entries)?;
        entries.sort_by(|a, b| a.0.cmp(&b.0));
        for (rel, path) in entries {
            let rel = validate_relative_path(&rel)?;
            let metadata = fs::metadata(&path)?;
            let options = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Deflated)
                .unix_permissions(unix_permissions(&metadata));
            writer
                .start_file(rel, options)
                .map_err(|err| anyhow!("cannot add to zip: {err}"))?;
            let mut file =
                File::open(&path).with_context(|| format!("cannot open {}", path.display()))?;
            std::io::copy(&mut file, &mut writer)
                .with_context(|| format!("cannot zip {}", path.display()))?;
        }
        writer.finish().map_err(|err| anyhow!("cannot finish zip: {err}"))?;
    }
    if zip_absolute.exists() {
        let _ = fs::remove_file(&zip_absolute);
    }
    fs::rename(&temp, &zip_absolute)
        .with_context(|| format!("cannot write {}", zip_absolute.display()))?;
    Ok(zip_absolute)
}

#[cfg(unix)]
fn unix_permissions(metadata: &fs::Metadata) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    metadata.permissions().mode() & 0o777
}

#[cfg(not(unix))]
fn unix_permissions(_metadata: &fs::Metadata) -> u32 {
    0o644
}

fn collect_export_files(root: &Path, dir: &Path, out: &mut Vec<(String, PathBuf)>) -> Result<()> {
    let mut entries: Vec<PathBuf> = fs::read_dir(dir)
        .with_context(|| format!("cannot read {}", dir.display()))?
        .flatten()
        .map(|entry| entry.path())
        .collect();
    entries.sort();
    for path in entries {
        let meta = fs::symlink_metadata(&path)
            .with_context(|| format!("cannot stat {}", path.display()))?;
        let rel = path
            .strip_prefix(root)
            .map(|value| value.components().filter_map(|c| match c {
                Component::Normal(text) => Some(text.to_string_lossy().into_owned()),
                _ => None,
            }).collect::<Vec<_>>().join("/"))
            .unwrap_or_default();
        if rel == "build" || rel.starts_with("build/") {
            continue;
        }
        if meta.file_type().is_symlink() {
            bail!("bundle contains a symlink: {}", path.display());
        }
        if meta.is_dir() {
            collect_export_files(root, &path, out)?;
        } else if meta.is_file() {
            out.push((rel, path));
        }
    }
    Ok(())
}

/// Helper for UI: read a previous backup manifest for display.
pub fn load_backup_manifest(backup_dir: &Path) -> Result<BackupManifest> {
    let path = backup_dir.join(BACKUP_MANIFEST_NAME);
    let raw = fs::read_to_string(&path)
        .with_context(|| format!("cannot read backup manifest {}", path.display()))?;
    serde_json::from_str(&raw)
        .map_err(|err| anyhow!("cannot parse backup manifest {}: {err}", path.display()))
}
