//! Managed component index, downloader, safe extraction and tool location.
//!
//! The embedded manifest pins exact FFmpeg LGPL release artifacts by URL,
//! SHA-256 and size. The downloader streams over HTTPS with rustls (through
//! `ureq`), supports cancellation/progress, verifies the downloaded bytes,
//! extracts only the required tool binaries through a traversal-safe extractor
//! and atomically moves the finished tree under
//! `<data>/components/<id>/<version>/`.
//!
//! The managed layout (`<data>/components/ffmpeg/<version>/bin/ffmpeg[.exe]`)
//! is compatible with [`crate::media::find_managed_tool`].

use std::collections::BTreeMap;
use std::env;
use std::fs::{self, File};
use std::io::{BufReader, BufWriter, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::config::BuilderConfig;
use crate::media::{self, CancelToken, MediaOptions, MediaTools};

pub const MANIFEST_JSON: &str = include_str!("manifest.json");
pub const INSTALLED_STATE_NAME: &str = "installed.json";
pub const COMPONENT_FORMAT: &str = "extended-radios.components/1";
pub const INSTALLED_STATE_FORMAT: &str = "extended-radios.component-install/1";
pub const DEFAULT_MAX_DOWNLOAD_BYTES: u64 = 512 * 1024 * 1024;
pub const DEFAULT_MAX_EXTRACT_FILES: usize = 32;
pub const DEFAULT_MAX_EXTRACT_BYTES: u64 = 768 * 1024 * 1024;

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ComponentLicense {
    pub name: String,
    pub source_url: String,
    #[serde(default)]
    pub license_url: Option<String>,
    #[serde(default)]
    pub build_source_url: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ArchiveKind {
    #[serde(rename = "zip")]
    Zip,
    #[serde(rename = "tar.xz")]
    TarXz,
}

impl ArchiveKind {
    pub fn as_str(self) -> &'static str {
        match self {
            ArchiveKind::Zip => "zip",
            ArchiveKind::TarXz => "tar.xz",
        }
    }
}

impl std::str::FromStr for ArchiveKind {
    type Err = anyhow::Error;

    fn from_str(raw: &str) -> Result<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "zip" => Ok(ArchiveKind::Zip),
            "tar.xz" | "txz" => Ok(ArchiveKind::TarXz),
            other => bail!("unsupported archive kind {other:?}"),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ComponentArtifact {
    pub platform: String,
    pub url: String,
    pub sha256: String,
    pub size: u64,
    pub archive: ArchiveKind,
    pub ffmpeg_entry: String,
    pub ffprobe_entry: String,
    #[serde(default)]
    pub license_entry: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ComponentDef {
    pub id: String,
    pub name: String,
    pub version: String,
    pub description: String,
    pub kind: String,
    pub license: ComponentLicense,
    pub source: String,
    #[serde(default)]
    pub homepage: Option<String>,
    pub artifacts: Vec<ComponentArtifact>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ComponentManifest {
    pub format: String,
    pub components: Vec<ComponentDef>,
}

pub fn embedded_manifest() -> Result<ComponentManifest> {
    let manifest: ComponentManifest = serde_json::from_str(MANIFEST_JSON)
        .context("embedded component manifest is not valid JSON")?;
    if manifest.format != COMPONENT_FORMAT {
        bail!(
            "unsupported component manifest format {:?}",
            manifest.format
        );
    }
    for def in &manifest.components {
        if def.id.trim().is_empty()
            || def.id.contains('/')
            || def.id.contains('\\')
            || def.id.contains("..")
        {
            bail!("bad component id {:?}", def.id);
        }
        if def.version.trim().is_empty()
            || def.version.contains('/')
            || def.version.contains('\\')
            || def.version.contains("..")
        {
            bail!("bad component version {:?} for {}", def.version, def.id);
        }
        for artifact in &def.artifacts {
            if artifact.sha256.len() != 64
                || !artifact.sha256.chars().all(|c| c.is_ascii_hexdigit())
            {
                bail!("bad sha256 for {} ({})", def.id, artifact.platform);
            }
            if !artifact.url.starts_with("https://") {
                bail!("component artifact URL must be HTTPS: {}", artifact.url);
            }
        }
    }
    Ok(manifest)
}

pub fn component_def(id: &str) -> Result<ComponentDef> {
    let manifest = embedded_manifest()?;
    manifest
        .components
        .into_iter()
        .find(|def| def.id == id)
        .ok_or_else(|| anyhow!("unknown component {id:?}"))
}

/// Runtime platform key used in the component manifest.
pub fn platform_key() -> Option<&'static str> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("windows", "x86_64") => Some("windows-x64"),
        ("linux", "x86_64") => Some("linux-x64"),
        _ => None,
    }
}

pub fn artifact_for_platform<'a>(
    def: &'a ComponentDef,
    platform: &str,
) -> Option<&'a ComponentArtifact> {
    def.artifacts.iter().find(|artifact| artifact.platform == platform)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ComponentStatus {
    Available,
    Installed,
    Missing,
    NeedsUpdate,
    Ready,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ComponentToolSource {
    Configured,
    Installed,
    Path,
}

/// Serializable component view for the UI status list.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ComponentInfo {
    pub id: String,
    pub name: String,
    pub version: String,
    pub description: String,
    pub kind: String,
    pub license: ComponentLicense,
    pub source: String,
    pub homepage: Option<String>,
    pub size: u64,
    pub artifacts: Vec<ComponentArtifact>,
    pub platform: String,
    pub installed: bool,
    pub installed_version: Option<String>,
    pub installed_path: Option<String>,
    pub resolved_path: Option<String>,
    pub ffmpeg_path: Option<String>,
    pub ffprobe_path: Option<String>,
    pub license_path: Option<String>,
    pub status: ComponentStatus,
    pub status_detail: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstalledState {
    pub format: String,
    pub id: String,
    pub version: String,
    pub platform: String,
    pub installed_at: String,
    pub archive_url: String,
    pub archive_sha256: String,
    pub archive_size: u64,
    pub ffmpeg_rel: String,
    pub ffprobe_rel: String,
    pub license_rel: Option<String>,
    pub ffmpeg_version: String,
    pub ffprobe_version: String,
}

#[derive(Debug, Clone)]
pub struct ComponentTools {
    pub id: String,
    pub ffmpeg: PathBuf,
    pub ffprobe: PathBuf,
    pub source: ComponentToolSource,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstallOutcome {
    pub id: String,
    pub version: String,
    pub platform: String,
    pub installed_dir: String,
    pub ffmpeg: String,
    pub ffprobe: String,
    pub license_path: Option<String>,
    pub ffmpeg_version: String,
    pub ffprobe_version: String,
    pub state_path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoveOutcome {
    pub id: String,
    pub removed_dir: Option<String>,
    pub removed_files: usize,
}

#[derive(Debug, Clone)]
pub struct DownloadProgress {
    pub downloaded: u64,
    pub total: Option<u64>,
    pub fraction: Option<f64>,
}

#[derive(Debug, Clone, Copy)]
pub struct ExtractLimits {
    pub max_files: usize,
    pub max_total_bytes: u64,
}

impl Default for ExtractLimits {
    fn default() -> Self {
        ExtractLimits {
            max_files: DEFAULT_MAX_EXTRACT_FILES,
            max_total_bytes: DEFAULT_MAX_EXTRACT_BYTES,
        }
    }
}

#[derive(Debug, Clone)]
pub struct ExtractSpec {
    pub entry: String,
    pub dest: String,
}

#[derive(Debug, Clone)]
pub struct ExtractedFile {
    pub entry: String,
    pub dest: String,
    pub size: u64,
    pub mode: Option<u32>,
}

#[derive(Debug, Clone, Default)]
pub struct ExtractSummary {
    pub files: Vec<ExtractedFile>,
    pub total_bytes: u64,
}

fn component_root(data_dir: &Path, id: &str) -> PathBuf {
    data_dir.join("components").join(id)
}

pub fn managed_version_dir(data_dir: &Path, id: &str, version: &str) -> PathBuf {
    component_root(data_dir, id).join(version)
}

pub fn installed_state_path(data_dir: &Path, id: &str) -> PathBuf {
    component_root(data_dir, id).join(INSTALLED_STATE_NAME)
}

fn temp_work_dir(parent: &Path, tag: &str) -> Result<PathBuf> {
    fs::create_dir_all(parent)
        .with_context(|| format!("cannot create directory {}", parent.display()))?;
    for _ in 0..100 {
        let serial = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = parent.join(format!(
            ".er-{tag}-{}-{serial}",
            std::process::id()
        ));
        match fs::create_dir(&path) {
            Ok(()) => return Ok(path),
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => {
                return Err(err)
                    .with_context(|| format!("cannot create temporary folder {}", path.display()));
            }
        }
    }
    bail!("cannot create temporary folder under {}", parent.display())
}

struct TempDirGuard {
    path: PathBuf,
}

impl TempDirGuard {
    fn new(parent: &Path, tag: &str) -> Result<Self> {
        Ok(Self {
            path: temp_work_dir(parent, tag)?,
        })
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn atomic_write(path: &Path, data: &[u8]) -> Result<()> {
    let Some(name) = path.file_name() else {
        bail!("output path must name a file: {}", path.display());
    };
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)
        .with_context(|| format!("cannot create directory {}", parent.display()))?;
    let serial = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let temp = parent.join(format!(
        ".{}.{}.{serial}.tmp",
        name.to_string_lossy(),
        std::process::id()
    ));
    {
        let mut file = File::create(&temp)
            .with_context(|| format!("cannot create temporary file {}", temp.display()))?;
        file.write_all(data)
            .with_context(|| format!("cannot write temporary file {}", temp.display()))?;
        let _ = file.sync_all();
    }
    match fs::rename(&temp, path) {
        Ok(()) => Ok(()),
        Err(first) => {
            if path.exists() {
                let _ = fs::remove_file(path);
                fs::rename(&temp, path).map_err(|err| {
                    let _ = fs::remove_file(&temp);
                    anyhow::Error::new(err).context(format!("cannot write {}", path.display()))
                })
            } else {
                let _ = fs::remove_file(&temp);
                Err(first).with_context(|| format!("cannot write {}", path.display()))
            }
        }
    }
}

fn tool_file_names(tool: &str) -> Vec<String> {
    #[cfg(windows)]
    {
        vec![format!("{tool}.exe")]
    }
    #[cfg(not(windows))]
    {
        vec![tool.to_string()]
    }
}

fn platform_tool_names(tool: &str) -> Vec<String> {
    let mut names = tool_file_names(tool);
    for extra in [format!("{tool}.exe"), tool.to_string()] {
        if !names.contains(&extra) {
            names.push(extra);
        }
    }
    names
}

fn is_executable_file(path: &Path) -> bool {
    path.is_file()
}

fn tool_looks_like(tool: &str, path: &Path) -> bool {
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    platform_tool_names(tool)
        .iter()
        .any(|candidate| candidate.to_ascii_lowercase() == name)
}

fn find_direct_tool(dir: &Path, tool: &str) -> Option<PathBuf> {
    for name in platform_tool_names(tool) {
        let candidate = dir.join(&name);
        if is_executable_file(&candidate) {
            return Some(candidate);
        }
    }
    None
}

fn collect_tool_matches(root: &Path, tool: &str, out: &mut Vec<PathBuf>, depth: usize) {
    if depth > 5 {
        return;
    }
    let Ok(entries) = fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if meta.is_dir() {
            collect_tool_matches(&path, tool, out, depth + 1);
        } else if meta.is_file() && tool_looks_like(tool, &path) {
            out.push(path);
        }
    }
}

fn find_tool_pair_in_tree(root: &Path, tool: &str) -> Option<PathBuf> {
    let mut matches = Vec::new();
    collect_tool_matches(root, tool, &mut matches, 0);
    matches.sort();
    matches.into_iter().rev().find(|candidate| {
        let Some(parent) = candidate.parent() else {
            return false;
        };
        let other = if tool == "ffmpeg" {
            "ffprobe"
        } else {
            "ffmpeg"
        };
        find_direct_tool(parent, other).is_some()
    })
}

fn sibling_tool(program: &Path, tool: &str) -> Option<PathBuf> {
    let dir = program.parent()?;
    if let Some(found) = find_direct_tool(dir, tool) {
        return Some(found);
    }
    if let Some(parent) = dir.parent() {
        if let Some(found) = find_direct_tool(parent, tool) {
            return Some(found);
        }
        if let Some(bin) = parent.join("bin").is_dir().then(|| parent.join("bin")) {
            if let Some(found) = find_direct_tool(&bin, tool) {
                return Some(found);
            }
        }
    }
    None
}

/// Locate an existing ffmpeg/ffprobe pair on disk from a binary or folder.
/// This is fully offline: no download and no version probe.
pub fn locate_existing(id: &str, path: &Path) -> Result<ComponentTools> {
    let _def = component_def(id)?;
    if id != "ffmpeg" {
        bail!("component {id:?} does not expose media tools");
    }
    if !path.exists() {
        bail!("configured path not found: {}", path.display());
    }
    let canonical = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    if canonical.is_file() {
        let name = canonical
            .file_name()
            .map(|name| name.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default();
        let is_probe = name.contains("ffprobe") || (name.contains("probe") && !name.contains("ffmpeg"));
        let (ffmpeg, ffprobe) = if is_probe {
            let ffmpeg = sibling_tool(&canonical, "ffmpeg").ok_or_else(|| {
                anyhow!(
                    "found ffprobe at {} but no sibling ffmpeg executable",
                    canonical.display()
                )
            })?;
            (ffmpeg, canonical)
        } else {
            let ffprobe = sibling_tool(&canonical, "ffprobe").ok_or_else(|| {
                anyhow!(
                    "found ffmpeg at {} but no sibling ffprobe executable",
                    canonical.display()
                )
            })?;
            (canonical, ffprobe)
        };
        return Ok(ComponentTools {
            id: id.to_string(),
            ffmpeg,
            ffprobe,
            source: ComponentToolSource::Configured,
        });
    }
    if !canonical.is_dir() {
        bail!("configured path is not a file or folder: {}", canonical.display());
    }
    let direct_ffmpeg = find_direct_tool(&canonical, "ffmpeg")
        .or_else(|| canonical.join("bin").is_dir().then(|| find_direct_tool(&canonical.join("bin"), "ffmpeg")).flatten());
    if let Some(ffmpeg) = direct_ffmpeg {
        let ffprobe = sibling_tool(&ffmpeg, "ffprobe").or_else(|| {
            find_direct_tool(&canonical, "ffprobe")
                .or_else(|| canonical.join("bin").is_dir().then(|| find_direct_tool(&canonical.join("bin"), "ffprobe")).flatten())
        });
        if let Some(ffprobe) = ffprobe {
            return Ok(ComponentTools {
                id: id.to_string(),
                ffmpeg,
                ffprobe,
                source: ComponentToolSource::Configured,
            });
        }
    }
    let ffmpeg = find_tool_pair_in_tree(&canonical, "ffmpeg").ok_or_else(|| {
        anyhow!(
            "no ffmpeg/ffprobe pair found under {}",
            canonical.display()
        )
    })?;
    let ffprobe = sibling_tool(&ffmpeg, "ffprobe").ok_or_else(|| {
        anyhow!(
            "no ffprobe executable found beside {}",
            ffmpeg.display()
        )
    })?;
    Ok(ComponentTools {
        id: id.to_string(),
        ffmpeg,
        ffprobe,
        source: ComponentToolSource::Configured,
    })
}

fn configured_tools(
    def: &ComponentDef,
    data_dir: &Path,
    config: &BuilderConfig,
) -> Result<Option<ComponentTools>> {
    let _ = data_dir;
    let has_direct = def.id == "ffmpeg"
        && (config
            .ffmpeg_path
            .as_deref()
            .is_some_and(|v| !v.trim().is_empty())
            || config
                .ffprobe_path
                .as_deref()
                .is_some_and(|v| !v.trim().is_empty()));
    let component_path = config
        .component_paths
        .as_ref()
        .and_then(|paths| paths.get(&def.id))
        .map(|value| value.trim())
        .filter(|value| !value.is_empty());

    let base = match component_path {
        Some(raw) => Some(locate_existing(&def.id, Path::new(raw))?),
        None => None,
    };
    if !has_direct {
        return Ok(base);
    }
    let ffmpeg_direct = config
        .ffmpeg_path
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from);
    let ffprobe_direct = config
        .ffprobe_path
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from);
    let ffmpeg = match ffmpeg_direct {
        Some(path) => {
            if !is_executable_file(&path) {
                bail!("configured ffmpeg path not found: {}", path.display());
            }
            path
        }
        None => {
            if let Some(tools) = &base {
                tools.ffmpeg.clone()
            } else if let Some(probe) = &ffprobe_direct {
                sibling_tool(probe, "ffmpeg").ok_or_else(|| {
                    anyhow!(
                        "found ffprobe at {} but no sibling ffmpeg executable",
                        probe.display()
                    )
                })?
            } else {
                bail!("configured ffmpeg path is missing");
            }
        }
    };
    let ffprobe = match ffprobe_direct {
        Some(path) => {
            if !is_executable_file(&path) {
                bail!("configured ffprobe path not found: {}", path.display());
            }
            path
        }
        None => {
            if let Some(tools) = &base {
                tools.ffprobe.clone()
            } else {
                sibling_tool(&ffmpeg, "ffprobe").ok_or_else(|| {
                    anyhow!(
                        "found ffmpeg at {} but no sibling ffprobe executable",
                        ffmpeg.display()
                    )
                })?
            }
        }
    };
    if !is_executable_file(&ffmpeg) {
        bail!("configured ffmpeg path not found: {}", ffmpeg.display());
    }
    if !is_executable_file(&ffprobe) {
        bail!("configured ffprobe path not found: {}", ffprobe.display());
    }
    Ok(Some(ComponentTools {
        id: def.id.clone(),
        ffmpeg,
        ffprobe,
        source: ComponentToolSource::Configured,
    }))
}

fn load_internal_state(data_dir: &Path, id: &str) -> Option<InstalledState> {
    let path = installed_state_path(data_dir, id);
    let raw = fs::read_to_string(path).ok()?;
    let state: InstalledState = serde_json::from_str(&raw).ok()?;
    (state.format == INSTALLED_STATE_FORMAT && state.id == id).then_some(state)
}

fn state_tools(data_dir: &Path, state: &InstalledState) -> Option<(PathBuf, PathBuf, PathBuf, Option<PathBuf>)> {
    let dir = managed_version_dir(data_dir, &state.id, &state.version);
    let ffmpeg = dir.join(&state.ffmpeg_rel);
    let ffprobe = dir.join(&state.ffprobe_rel);
    let license = state
        .license_rel
        .as_ref()
        .map(|rel| dir.join(rel))
        .filter(|path| path.is_file());
    if ffmpeg.is_file() && ffprobe.is_file() {
        Some((dir, ffmpeg, ffprobe, license))
    } else {
        None
    }
}

fn find_path_tools() -> Result<Option<(PathBuf, PathBuf)>> {
    let env_ffmpeg = env::var("FFMPEG_PATH").ok();
    let env_ffprobe = env::var("FFPROBE_PATH").ok();
    let has_env = |value: &Option<String>| {
        value
            .as_deref()
            .map(|v| !v.trim().is_empty())
            .unwrap_or(false)
    };
    let path_var = env::var_os("PATH");
    let ffmpeg = if has_env(&env_ffmpeg) {
        media::locate_tool("ffmpeg", None, env_ffmpeg.as_deref(), None, None)?
    } else {
        match media::locate_tool("ffmpeg", None, None, None, path_var.as_deref()) {
            Ok(path) => path,
            Err(_) => return Ok(None),
        }
    };
    let ffprobe = if has_env(&env_ffprobe) {
        media::locate_tool("ffprobe", None, env_ffprobe.as_deref(), None, None)?
    } else {
        match media::locate_tool("ffprobe", None, None, None, path_var.as_deref()) {
            Ok(path) => path,
            Err(_) => return Ok(None),
        }
    };
    Ok(Some((ffmpeg, ffprobe)))
}

/// Resolve configured, managed, then PATH/environment tools for a component.
///
/// Configured paths are strict overrides: an invalid configured path returns
/// an error rather than silently falling through. Returns `Ok(None)` when no
/// tool is configured, installed or found on PATH.
pub fn resolve_component_tools(
    id: &str,
    data_dir: &Path,
    config: &BuilderConfig,
) -> Result<Option<ComponentTools>> {
    let def = component_def(id)?;
    if let Some(tools) = configured_tools(&def, data_dir, config)? {
        return Ok(Some(tools));
    }
    if let Some(state) = load_internal_state(data_dir, id) {
        if let Some((_, ffmpeg, ffprobe, _)) = state_tools(data_dir, &state) {
            return Ok(Some(ComponentTools {
                id: id.to_string(),
                ffmpeg,
                ffprobe,
                source: ComponentToolSource::Installed,
            }));
        }
    }
    if id == "ffmpeg" {
        let components = data_dir.join("components");
        if let (Some(ffmpeg), Some(ffprobe)) = (
            media::find_managed_tool(&components, "ffmpeg"),
            media::find_managed_tool(&components, "ffprobe"),
        ) {
            if ffmpeg.is_file() && ffprobe.is_file() {
                return Ok(Some(ComponentTools {
                    id: id.to_string(),
                    ffmpeg,
                    ffprobe,
                    source: ComponentToolSource::Installed,
                }));
            }
        }
    }
    if let Some((ffmpeg, ffprobe)) = find_path_tools()? {
        return Ok(Some(ComponentTools {
            id: id.to_string(),
            ffmpeg,
            ffprobe,
            source: ComponentToolSource::Path,
        }));
    }
    Ok(None)
}

/// Build [`MediaOptions`] that honor config overrides and the data directory's
/// managed component folder. CLI/request explicit paths should be applied on
/// top of the returned options and take precedence.
pub fn media_options_from_config(
    data_dir: &Path,
    config: &BuilderConfig,
) -> Result<MediaOptions> {
    let mut options = MediaOptions {
        ffmpeg: config
            .ffmpeg_path
            .as_deref()
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from),
        ffprobe: config
            .ffprobe_path
            .as_deref()
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from),
        components_dir: Some(data_dir.join("components")),
    };
    if options.ffmpeg.is_some() || options.ffprobe.is_some() {
        if let Some(tools) = configured_tools(&component_def("ffmpeg")?, data_dir, config)? {
            options.ffmpeg = Some(tools.ffmpeg);
            options.ffprobe = Some(tools.ffprobe);
        }
    } else if let Some(path) = config
        .component_paths
        .as_ref()
        .and_then(|paths| paths.get("ffmpeg"))
        .map(|value| value.trim())
        .filter(|value| !value.is_empty())
    {
        let tools = locate_existing("ffmpeg", Path::new(path))?;
        options.ffmpeg = Some(tools.ffmpeg);
        options.ffprobe = Some(tools.ffprobe);
    }
    Ok(options)
}

/// List all manifest components with current status for the UI.
pub fn list_components(data_dir: &Path, config: &BuilderConfig) -> Result<Vec<ComponentInfo>> {
    let manifest = embedded_manifest()?;
    let platform = platform_key().unwrap_or("unsupported");
    let mut out = Vec::new();
    for def in manifest.components {
        let artifact = artifact_for_platform(&def, platform).cloned();
        let mut info = ComponentInfo {
            id: def.id.clone(),
            name: def.name.clone(),
            version: def.version.clone(),
            description: def.description.clone(),
            kind: def.kind.clone(),
            license: def.license.clone(),
            source: def.source.clone(),
            homepage: def.homepage.clone(),
            size: artifact.as_ref().map(|a| a.size).unwrap_or(0),
            artifacts: def.artifacts.clone(),
            platform: platform.to_string(),
            installed: false,
            installed_version: None,
            installed_path: None,
            resolved_path: None,
            ffmpeg_path: None,
            ffprobe_path: None,
            license_path: None,
            status: ComponentStatus::Missing,
            status_detail: None,
        };
        let configured = configured_tools(&def, data_dir, config);
        let state = load_internal_state(data_dir, &def.id);
        match configured {
            Err(err) => {
                info.status = ComponentStatus::Missing;
                info.status_detail = Some(format!("{err:#}"));
                if let Some(state) = state.as_ref() {
                    info.installed_version = Some(state.version.clone());
                }
                out.push(info);
                continue;
            }
            Ok(Some(tools)) => {
                info.resolved_path = Some(tools.ffmpeg.to_string_lossy().into_owned());
                if def.id == "ffmpeg" {
                    info.ffmpeg_path = Some(tools.ffmpeg.to_string_lossy().into_owned());
                    info.ffprobe_path = Some(tools.ffprobe.to_string_lossy().into_owned());
                }
                if let Some(state) = state.as_ref() {
                    if let Some((dir, _ffmpeg, _ffprobe, license)) = state_tools(data_dir, state) {
                        info.installed = true;
                        info.installed_version = Some(state.version.clone());
                        info.installed_path = Some(dir.to_string_lossy().into_owned());
                        info.license_path = license.map(|p| p.to_string_lossy().into_owned());
                    }
                }
                info.status = ComponentStatus::Ready;
                info.status_detail = Some("using configured location".to_string());
                out.push(info);
                continue;
            }
            Ok(None) => {}
        }

        if let Some(state) = state.as_ref() {
            info.installed_version = Some(state.version.clone());
            if let Some((dir, ffmpeg, ffprobe, license)) = state_tools(data_dir, state) {
                info.installed = true;
                info.installed_path = Some(dir.to_string_lossy().into_owned());
                info.resolved_path = Some(ffmpeg.to_string_lossy().into_owned());
                if def.id == "ffmpeg" {
                    info.ffmpeg_path = Some(ffmpeg.to_string_lossy().into_owned());
                    info.ffprobe_path = Some(ffprobe.to_string_lossy().into_owned());
                }
                info.license_path = license.map(|p| p.to_string_lossy().into_owned());
                if state.version == def.version {
                    info.status = ComponentStatus::Installed;
                } else {
                    info.status = ComponentStatus::NeedsUpdate;
                    info.status_detail = Some(format!(
                        "installed version {} differs from manifest version {}",
                        state.version, def.version
                    ));
                }
            } else {
                info.installed = false;
                info.status = ComponentStatus::NeedsUpdate;
                info.status_detail = Some("installed files are missing or incomplete".to_string());
            }
            out.push(info);
            continue;
        }

        if def.id == "ffmpeg" {
            let components = data_dir.join("components");
            if let (Some(ffmpeg), Some(ffprobe)) = (
                media::find_managed_tool(&components, "ffmpeg"),
                media::find_managed_tool(&components, "ffprobe"),
            ) {
                if ffmpeg.is_file() && ffprobe.is_file() {
                    info.installed = true;
                    info.resolved_path = Some(ffmpeg.to_string_lossy().into_owned());
                    info.ffmpeg_path = Some(ffmpeg.to_string_lossy().into_owned());
                    info.ffprobe_path = Some(ffprobe.to_string_lossy().into_owned());
                    if let Some(parent) = ffmpeg.parent() {
                        info.installed_path = parent.parent().map(|p| p.to_string_lossy().into_owned());
                    }
                    info.status = ComponentStatus::Installed;
                    info.status_detail = Some("managed files found without installed state".to_string());
                    out.push(info);
                    continue;
                }
            }
        }

        match find_path_tools() {
            Ok(Some((ffmpeg, ffprobe))) => {
                info.resolved_path = Some(ffmpeg.to_string_lossy().into_owned());
                if def.id == "ffmpeg" {
                    info.ffmpeg_path = Some(ffmpeg.to_string_lossy().into_owned());
                    info.ffprobe_path = Some(ffprobe.to_string_lossy().into_owned());
                }
                info.status = ComponentStatus::Ready;
                info.status_detail = Some("found on PATH or environment override".to_string());
            }
            Err(err) => {
                info.status = ComponentStatus::Missing;
                info.status_detail = Some(format!("{err:#}"));
            }
            Ok(None) => {
                if artifact.is_some() {
                    info.status = ComponentStatus::Available;
                    info.status_detail = Some("available to download".to_string());
                } else {
                    info.status = ComponentStatus::Missing;
                    info.status_detail = Some(format!(
                        "no artifact for platform {platform:?} and no existing tools found"
                    ));
                }
            }
        }
        out.push(info);
    }
    Ok(out)
}

pub fn sha256_file(path: &Path) -> Result<String> {
    let mut file =
        File::open(path).with_context(|| format!("cannot open {}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let read = file
            .read(&mut buf)
            .with_context(|| format!("cannot read {}", path.display()))?;
        if read == 0 {
            break;
        }
        hasher.update(&buf[..read]);
    }
    Ok(hex::encode(hasher.finalize()))
}

pub fn verify_downloaded_artifact(path: &Path, artifact: &ComponentArtifact) -> Result<()> {
    let metadata = fs::metadata(path)
        .with_context(|| format!("downloaded artifact is missing: {}", path.display()))?;
    if !metadata.is_file() {
        bail!("downloaded artifact is not a file: {}", path.display());
    }
    if metadata.len() != artifact.size {
        bail!(
            "downloaded artifact size {} does not match expected {} for {}",
            metadata.len(),
            artifact.size,
            artifact.url
        );
    }
    let got = sha256_file(path)?;
    if !got.eq_ignore_ascii_case(&artifact.sha256) {
        bail!(
            "downloaded artifact SHA-256 mismatch: got {got}, expected {}",
            artifact.sha256
        );
    }
    Ok(())
}


#[cfg(windows)]
fn build_http_agent() -> Result<ureq::Agent> {
    // On Windows use the OS TLS backend (schannel) so the portable build has
    // no OpenSSL or Crypto C toolchain dependency.
    let connector = ureq::native_tls::TlsConnector::new()
        .map_err(|err| anyhow!("cannot initialize Windows TLS: {err}"))?;
    Ok(ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(30))
        .tls_connector(std::sync::Arc::new(connector))
        .build())
}

#[cfg(not(windows))]
fn build_http_agent() -> Result<ureq::Agent> {
    // Linux/dev uses rustls with bundled webpki roots.
    Ok(ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(30))
        .build())
}

fn download_to_file<F>(
    url: &str,
    dest: &Path,
    artifact: &ComponentArtifact,
    cancel: Option<&CancelToken>,
    progress: &mut F,
) -> Result<u64>
where
    F: FnMut(DownloadProgress),
{
    if let Some(token) = cancel {
        if token.is_cancelled() {
            return Err(media::cancelled_error());
        }
    }
    if artifact.size > DEFAULT_MAX_DOWNLOAD_BYTES {
        bail!(
            "artifact size {} exceeds the configured download limit {}",
            artifact.size,
            DEFAULT_MAX_DOWNLOAD_BYTES
        );
    }
    let agent = build_http_agent()?;
    let response = agent
        .get(url)
        .call()
        .map_err(|err| anyhow!("download failed for {url}: {err}"))?;
    let total = response
        .header("Content-Length")
        .and_then(|value| value.trim().parse::<u64>().ok());
    if let Some(total) = total {
        if total != artifact.size {
            bail!(
                "server reports {total} bytes but manifest expects {} for {url}",
                artifact.size
            );
        }
    }
    let mut reader = response.into_reader();
    let parent = dest.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)
        .with_context(|| format!("cannot create directory {}", parent.display()))?;
    let mut file =
        File::create(dest).with_context(|| format!("cannot create {}", dest.display()))?;
    let mut downloaded = 0u64;
    let mut buf = vec![0u8; 64 * 1024];
    let mut hasher = Sha256::new();
    loop {
        if let Some(token) = cancel {
            if token.is_cancelled() {
                let _ = fs::remove_file(dest);
                return Err(media::cancelled_error());
            }
        }
        let read = reader
            .read(&mut buf)
            .with_context(|| format!("download stream failed for {url}"))?;
        if read == 0 {
            break;
        }
        downloaded += read as u64;
        if downloaded > artifact.size || downloaded > DEFAULT_MAX_DOWNLOAD_BYTES {
            let _ = fs::remove_file(dest);
            bail!(
                "download exceeded expected size {} for {url}",
                artifact.size
            );
        }
        hasher.update(&buf[..read]);
        file.write_all(&buf[..read])
            .with_context(|| format!("cannot write {}", dest.display()))?;
        let fraction = if artifact.size > 0 {
            Some(downloaded as f64 / artifact.size as f64)
        } else {
            None
        };
        progress(DownloadProgress {
            downloaded,
            total,
            fraction,
        });
    }
    file.flush().ok();
    let _ = file.sync_all();
    if downloaded != artifact.size {
        let _ = fs::remove_file(dest);
        bail!(
            "download produced {downloaded} bytes, expected {} for {url}",
            artifact.size
        );
    }
    drop(file);
    let got = hex::encode(hasher.finalize());
    if !got.eq_ignore_ascii_case(&artifact.sha256) {
        let _ = fs::remove_file(dest);
        bail!(
            "downloaded artifact SHA-256 mismatch: got {got}, expected {}",
            artifact.sha256
        );
    }
    Ok(downloaded)
}

fn validate_archive_name(raw: &str) -> Result<String> {
    if raw.contains('\0') {
        bail!("archive entry contains NUL: {raw:?}");
    }
    let normalized = raw.replace('\\', "/");
    if normalized.starts_with('/') {
        bail!("archive entry uses an absolute path: {raw:?}");
    }
    if normalized.as_bytes().get(1) == Some(&b':') {
        bail!("archive entry uses a drive path: {raw:?}");
    }
    let mut parts = Vec::new();
    for part in normalized.split('/') {
        match part {
            "" | "." => continue,
            ".." => bail!("archive entry escapes its root: {raw:?}"),
            part if part.contains(':') => bail!("archive entry has a drive/stream component: {raw:?}"),
            part => parts.push(part),
        }
    }
    if parts.is_empty() {
        bail!("archive entry has an empty path: {raw:?}");
    }
    Ok(parts.join("/"))
}

fn validate_relative_dest(raw: &str) -> Result<PathBuf> {
    let normalized = validate_archive_name(raw)?;
    let mut out = PathBuf::new();
    for component in normalized.split('/') {
        out.push(component);
    }
    for component in out.components() {
        if !matches!(component, Component::Normal(_)) {
            bail!("unsafe destination path {raw:?}");
        }
    }
    Ok(out)
}

fn safe_join(base: &Path, relative: &str) -> Result<PathBuf> {
    Ok(base.join(validate_relative_dest(relative)?))
}

#[cfg(unix)]
fn apply_mode(path: &Path, mode: Option<u32>) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    if let Some(mode) = mode {
        let permissions = fs::Permissions::from_mode(mode & 0o777);
        fs::set_permissions(path, permissions)
            .with_context(|| format!("cannot set permissions on {}", path.display()))?;
    }
    Ok(())
}

#[cfg(not(unix))]
fn apply_mode(_path: &Path, _mode: Option<u32>) -> Result<()> {
    Ok(())
}

fn copy_limited<R: Read>(
    mut reader: R,
    dest: &Path,
    max_bytes: u64,
    total_bytes: &mut u64,
    limits: &ExtractLimits,
) -> Result<u64> {
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("cannot create directory {}", parent.display()))?;
    }
    let mut file =
        File::create(dest).with_context(|| format!("cannot create {}", dest.display()))?;
    let mut buf = [0u8; 64 * 1024];
    let mut written = 0u64;
    loop {
        let read = reader
            .read(&mut buf)
            .with_context(|| format!("cannot read archive entry for {}", dest.display()))?;
        if read == 0 {
            break;
        }
        written += read as u64;
        *total_bytes += read as u64;
        if written > max_bytes || *total_bytes > limits.max_total_bytes {
            let _ = fs::remove_file(dest);
            bail!(
                "archive entry exceeds extraction size limit ({} bytes total)",
                limits.max_total_bytes
            );
        }
        file.write_all(&buf[..read])
            .with_context(|| format!("cannot write {}", dest.display()))?;
    }
    file.flush().ok();
    Ok(written)
}

/// Safely extract selected entries from a zip or tar.xz archive.
///
/// Every entry path in the archive is validated (absolute paths, drive
/// prefixes, `..`, NULs and symlinks are rejected). Only entries listed in
/// `specs` are extracted, with file count and total uncompressed size limits.
/// Unix mode bits (including executable bits) are preserved.
pub fn extract_archive_safe(
    archive_path: &Path,
    kind: ArchiveKind,
    specs: &[ExtractSpec],
    dest_dir: &Path,
    limits: &ExtractLimits,
) -> Result<ExtractSummary> {
    if specs.len() > limits.max_files {
        bail!(
            "selected entry count {} exceeds limit {}",
            specs.len(),
            limits.max_files
        );
    }
    let mut wanted: BTreeMap<String, (String, String)> = BTreeMap::new();
    for spec in specs {
        let entry = validate_archive_name(&spec.entry)?;
        validate_relative_dest(&spec.dest)?;
        if wanted
            .insert(entry.clone(), (entry.clone(), spec.dest.clone()))
            .is_some()
        {
            bail!("duplicate extraction spec for {entry}");
        }
    }
    fs::create_dir_all(dest_dir)
        .with_context(|| format!("cannot create extraction folder {}", dest_dir.display()))?;
    match kind {
        ArchiveKind::Zip => extract_zip_safe(archive_path, &mut wanted, dest_dir, limits),
        ArchiveKind::TarXz => extract_tar_xz_safe(archive_path, &mut wanted, dest_dir, limits),
    }
}

fn extract_zip_safe(
    archive_path: &Path,
    wanted: &mut BTreeMap<String, (String, String)>,
    dest_dir: &Path,
    limits: &ExtractLimits,
) -> Result<ExtractSummary> {
    let file = File::open(archive_path)
        .with_context(|| format!("cannot open archive {}", archive_path.display()))?;
    let mut archive = zip::ZipArchive::new(file)
        .map_err(|err| anyhow!("cannot read zip archive {}: {err}", archive_path.display()))?;
    let mut summary = ExtractSummary::default();
    for index in 0..archive.len() {
        let mut entry = archive
            .by_index(index)
            .map_err(|err| anyhow!("cannot read zip entry {index}: {err}"))?;
        let normalized = validate_archive_name(entry.name())?;
        if let Some(mode) = entry.unix_mode() {
            let file_type = mode & 0o170000;
            if file_type == 0o120000 {
                bail!("zip archive contains a symlink entry: {}", entry.name());
            }
        }
        if entry.is_dir() {
            continue;
        }
        let Some((_, dest)) = wanted.remove(&normalized) else {
            continue;
        };
        if summary.files.len() >= limits.max_files {
            bail!("archive contains more selected files than limit {}", limits.max_files);
        }
        let dest_path = safe_join(dest_dir, &dest)?;
        let declared = entry.size();
        if summary.total_bytes.saturating_add(declared) > limits.max_total_bytes {
            bail!(
                "selected archive entries exceed extraction size limit ({} bytes)",
                limits.max_total_bytes
            );
        }
        let mode = entry.unix_mode();
        let single_limit = limits
            .max_total_bytes
            .saturating_sub(summary.total_bytes)
            .max(declared);
        let written = copy_limited(&mut entry, &dest_path, single_limit, &mut summary.total_bytes, limits)?;
        apply_mode(&dest_path, mode)?;
        summary.files.push(ExtractedFile {
            entry: normalized,
            dest,
            size: written,
            mode,
        });
    }
    if !wanted.is_empty() {
        let missing: Vec<String> = wanted.keys().cloned().collect();
        bail!("archive is missing required entries: {}", missing.join(", "));
    }
    Ok(summary)
}

fn extract_tar_xz_safe(
    archive_path: &Path,
    wanted: &mut BTreeMap<String, (String, String)>,
    dest_dir: &Path,
    limits: &ExtractLimits,
) -> Result<ExtractSummary> {
    let parent = archive_path.parent().unwrap_or_else(|| Path::new("."));
    let serial = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let tar_path = parent.join(format!(
        ".er-extract-{}-{serial}.tar",
        std::process::id()
    ));
    struct Cleanup(PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = fs::remove_file(&self.0);
        }
    }
    let _cleanup = Cleanup(tar_path.clone());
    {
        let mut input = BufReader::new(
            File::open(archive_path)
                .with_context(|| format!("cannot open archive {}", archive_path.display()))?,
        );
        let output_file = File::create(&tar_path)
            .with_context(|| format!("cannot create temporary tar {}", tar_path.display()))?;
        let mut output = BufWriter::new(output_file);
        lzma_rs::xz_decompress(&mut input, &mut output)
            .map_err(|err| anyhow!("cannot decompress xz archive {}: {err}", archive_path.display()))?;
        output
            .flush()
            .with_context(|| format!("cannot flush temporary tar {}", tar_path.display()))?;
    }
    let mut archive = tar::Archive::new(
        File::open(&tar_path)
            .with_context(|| format!("cannot open temporary tar {}", tar_path.display()))?,
    );
    let mut summary = ExtractSummary::default();
    let entries = archive
        .entries()
        .map_err(|err| anyhow!("cannot read tar archive {}: {err}", archive_path.display()))?;
    for entry in entries {
        let mut entry = entry.map_err(|err| anyhow!("cannot read tar entry: {err}"))?;
        let raw_name = String::from_utf8_lossy(&entry.path_bytes()).into_owned();
        let normalized = validate_archive_name(&raw_name)?;
        let entry_type = entry.header().entry_type();
        if entry_type.is_symlink() || entry_type.is_hard_link() {
            bail!("tar archive contains a link entry: {raw_name}");
        }
        if entry_type.is_dir() || entry_type.is_gnu_longname() || entry_type.is_pax_global_extensions() {
            continue;
        }
        if !entry_type.is_file() {
            if wanted.contains_key(&normalized) {
                bail!("selected tar entry is not a regular file: {raw_name}");
            }
            continue;
        }
        let Some((_, dest)) = wanted.remove(&normalized) else {
            continue;
        };
        if summary.files.len() >= limits.max_files {
            bail!("archive contains more selected files than limit {}", limits.max_files);
        }
        let dest_path = safe_join(dest_dir, &dest)?;
        let declared = entry.size();
        if summary.total_bytes.saturating_add(declared) > limits.max_total_bytes {
            bail!(
                "selected archive entries exceed extraction size limit ({} bytes)",
                limits.max_total_bytes
            );
        }
        let mode = entry.header().mode().ok();
        let remaining = limits
            .max_total_bytes
            .saturating_sub(summary.total_bytes)
            .max(declared);
        let written = copy_limited(&mut entry, &dest_path, remaining, &mut summary.total_bytes, limits)?;
        apply_mode(&dest_path, mode)?;
        summary.files.push(ExtractedFile {
            entry: normalized,
            dest,
            size: written,
            mode,
        });
    }
    if !wanted.is_empty() {
        let missing: Vec<String> = wanted.keys().cloned().collect();
        bail!("archive is missing required entries: {}", missing.join(", "));
    }
    Ok(summary)
}

fn probe_tool_version(program: &Path, tool: &str) -> Result<String> {
    let mut command = Command::new(program);
    command.arg("-version");
    crate::media::hide_console_window(&mut command);
    let output = command
        .output()
        .with_context(|| format!("cannot start {} at {}", tool, program.display()))?;
    if !output.status.success() {
        bail!(
            "{} version probe failed at {}: exit status {}",
            tool,
            program.display(),
            output.status
        );
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let first = text.lines().next().unwrap_or("").trim().to_string();
    if first.is_empty() {
        bail!("{} version probe produced no output at {}", tool, program.display());
    }
    Ok(first)
}

fn managed_binary_name(platform: &str, tool: &str) -> String {
    if platform.starts_with("windows") {
        format!("{tool}.exe")
    } else {
        tool.to_string()
    }
}

fn extract_specs(artifact: &ComponentArtifact) -> Vec<ExtractSpec> {
    let mut specs = vec![
        ExtractSpec {
            entry: artifact.ffmpeg_entry.clone(),
            dest: format!("bin/{}", managed_binary_name(&artifact.platform, "ffmpeg")),
        },
        ExtractSpec {
            entry: artifact.ffprobe_entry.clone(),
            dest: format!("bin/{}", managed_binary_name(&artifact.platform, "ffprobe")),
        },
    ];
    if let Some(license) = &artifact.license_entry {
        specs.push(ExtractSpec {
            entry: license.clone(),
            dest: "LICENSE.txt".to_string(),
        });
    }
    specs
}

fn install_archive_verified(
    data_dir: &Path,
    def: &ComponentDef,
    artifact: &ComponentArtifact,
    archive_path: &Path,
    cancel: Option<&CancelToken>,
) -> Result<InstallOutcome> {
    if let Some(token) = cancel {
        if token.is_cancelled() {
            return Err(media::cancelled_error());
        }
    }
    let components_dir = data_dir.join("components");
    let staging = TempDirGuard::new(&components_dir, "staging")?;
    let specs = extract_specs(artifact);
    extract_archive_safe(
        archive_path,
        artifact.archive,
        &specs,
        staging.path(),
        &ExtractLimits::default(),
    )?;
    if let Some(token) = cancel {
        if token.is_cancelled() {
            return Err(media::cancelled_error());
        }
    }
    let ffmpeg_rel = format!("bin/{}", managed_binary_name(&artifact.platform, "ffmpeg"));
    let ffprobe_rel = format!("bin/{}", managed_binary_name(&artifact.platform, "ffprobe"));
    let ffmpeg_path = staging.path().join(&ffmpeg_rel);
    let ffprobe_path = staging.path().join(&ffprobe_rel);
    let ffmpeg_version = probe_tool_version(&ffmpeg_path, "ffmpeg")?;
    let ffprobe_version = probe_tool_version(&ffprobe_path, "ffprobe")?;
    if let Some(token) = cancel {
        if token.is_cancelled() {
            return Err(media::cancelled_error());
        }
    }
    let license_rel = artifact
        .license_entry
        .as_ref()
        .map(|_| "LICENSE.txt".to_string())
        .filter(|rel| staging.path().join(rel).is_file());

    let version_dir = managed_version_dir(data_dir, &def.id, &def.version);
    if let Some(parent) = version_dir.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("cannot create directory {}", parent.display()))?;
    }
    if version_dir.exists() {
        let old = temp_work_dir(&components_dir, "old")?;
        let _ = fs::remove_dir(&old);
        if fs::rename(&version_dir, &old).is_ok() {
            let _ = fs::remove_dir_all(&old);
        } else {
            fs::remove_dir_all(&version_dir).with_context(|| {
                format!("cannot replace existing component {}", version_dir.display())
            })?;
        }
    }
    let staging_path = staging.path().to_path_buf();
    if let Err(err) = fs::rename(&staging_path, &version_dir) {
        // Cross-device or fallback: copy the small staging tree then remove it.
        let copy_result = copy_dir_recursive(&staging_path, &version_dir);
        if let Err(copy_err) = copy_result {
            let _ = fs::remove_dir_all(&version_dir);
            return Err(copy_err).with_context(|| {
                format!(
                    "cannot move component into {} (rename error: {err})",
                    version_dir.display()
                )
            });
        }
        let _ = fs::remove_dir_all(&staging_path);
    }

    let state = InstalledState {
        format: INSTALLED_STATE_FORMAT.to_string(),
        id: def.id.clone(),
        version: def.version.clone(),
        platform: artifact.platform.clone(),
        installed_at: chrono::Utc::now().to_rfc3339(),
        archive_url: artifact.url.clone(),
        archive_sha256: artifact.sha256.clone(),
        archive_size: artifact.size,
        ffmpeg_rel: ffmpeg_rel.clone(),
        ffprobe_rel: ffprobe_rel.clone(),
        license_rel: license_rel.clone(),
        ffmpeg_version: ffmpeg_version.clone(),
        ffprobe_version: ffprobe_version.clone(),
    };
    let state_path = installed_state_path(data_dir, &def.id);
    let state_json = serde_json::to_string_pretty(&state)? + "\n";
    if let Err(err) = atomic_write(&state_path, state_json.as_bytes()) {
        let _ = fs::remove_dir_all(&version_dir);
        return Err(err);
    }
    let license_path = license_rel
        .as_ref()
        .map(|rel| version_dir.join(rel))
        .filter(|path| path.is_file());
    Ok(InstallOutcome {
        id: def.id.clone(),
        version: def.version.clone(),
        platform: artifact.platform.clone(),
        installed_dir: version_dir.to_string_lossy().into_owned(),
        ffmpeg: version_dir.join(&ffmpeg_rel).to_string_lossy().into_owned(),
        ffprobe: version_dir.join(&ffprobe_rel).to_string_lossy().into_owned(),
        license_path: license_path.map(|p| p.to_string_lossy().into_owned()),
        ffmpeg_version,
        ffprobe_version,
        state_path: state_path.to_string_lossy().into_owned(),
    })
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> Result<()> {
    fs::create_dir_all(dst)
        .with_context(|| format!("cannot create directory {}", dst.display()))?;
    for entry in fs::read_dir(src)
        .with_context(|| format!("cannot read directory {}", src.display()))?
    {
        let entry = entry?;
        let path = entry.path();
        let metadata = entry.metadata()?;
        let target = dst.join(entry.file_name());
        if metadata.is_dir() {
            copy_dir_recursive(&path, &target)?;
        } else if metadata.is_file() {
            fs::copy(&path, &target)
                .with_context(|| format!("cannot copy {} to {}", path.display(), target.display()))?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let mode = metadata.permissions().mode();
                let _ = fs::set_permissions(&target, fs::Permissions::from_mode(mode));
            }
        }
    }
    Ok(())
}

/// Download, verify, extract, probe and install a component from the embedded
/// manifest. Progress is reported as bytes arrive; cancellation removes temp
/// files and leaves any existing installation untouched.
pub fn install_component_with_progress<F>(
    id: &str,
    data_dir: &Path,
    cancel: Option<&CancelToken>,
    mut progress: F,
) -> Result<InstallOutcome>
where
    F: FnMut(DownloadProgress),
{
    let def = component_def(id)?;
    let platform = platform_key()
        .ok_or_else(|| anyhow!("component downloads are not supported on this platform"))?;
    let artifact = artifact_for_platform(&def, platform)
        .ok_or_else(|| anyhow!("no component artifact for platform {platform}"))?;
    let components_dir = data_dir.join("components");
    let temp = TempDirGuard::new(&components_dir, "download")?;
    let file_name = artifact
        .url
        .rsplit('/')
        .next()
        .filter(|name| !name.is_empty() && !name.contains(".."))
        .unwrap_or("component.archive");
    let archive_path = temp.path().join(file_name);
    download_to_file(
        &artifact.url,
        &archive_path,
        artifact,
        cancel,
        &mut progress,
    )?;
    verify_downloaded_artifact(&archive_path, artifact)?;
    install_archive_verified(data_dir, &def, artifact, &archive_path, cancel)
}

/// Download and install the latest manifest version of `id`.
pub fn install_component(id: &str, data_dir: &Path) -> Result<InstallOutcome> {
    install_component_with_progress(id, data_dir, None, |_| {})
}

/// Remove the managed installation tree for `id`. External tools located by
/// the user via config are never touched by this function.
pub fn remove_component(id: &str, data_dir: &Path) -> Result<RemoveOutcome> {
    let _def = component_def(id)?;
    let root = component_root(data_dir, id);
    if !root.exists() {
        return Ok(RemoveOutcome {
            id: id.to_string(),
            removed_dir: None,
            removed_files: 0,
        });
    }
    let mut removed_files = 0usize;
    count_files(&root, &mut removed_files);
    fs::remove_dir_all(&root)
        .with_context(|| format!("cannot remove component folder {}", root.display()))?;
    Ok(RemoveOutcome {
        id: id.to_string(),
        removed_dir: Some(root.to_string_lossy().into_owned()),
        removed_files,
    })
}

fn count_files(dir: &Path, count: &mut usize) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            count_files(&path, count);
        } else if path.is_file() {
            *count += 1;
        }
    }
}

/// Reinstall a managed component by removing its managed copies then
/// downloading/installing the pinned manifest version again.
pub fn repair_component(id: &str, data_dir: &Path) -> Result<InstallOutcome> {
    remove_component(id, data_dir)?;
    install_component(id, data_dir)
}

/// Locate an existing installation and persist it as the configured path in
/// `<config_path>` (offline; does not copy files into the data directory).
pub fn store_located_component(
    id: &str,
    path: &Path,
    config_path: &Path,
) -> Result<ComponentTools> {
    let tools = locate_existing(id, path)?;
    let canonical = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let mut config = BuilderConfig::load(config_path)?;
    let paths = config.component_paths.get_or_insert_with(BTreeMap::new);
    paths.insert(
        id.to_string(),
        canonical.to_string_lossy().into_owned(),
    );
    if id == "ffmpeg" {
        config.ffmpeg_path = Some(tools.ffmpeg.to_string_lossy().into_owned());
        config.ffprobe_path = Some(tools.ffprobe.to_string_lossy().into_owned());
    }
    config.save(config_path)?;
    Ok(tools)
}

/// Remove a configured component location from the config file without
/// touching the external files on disk. Returns true when the config changed.
pub fn clear_component_location(id: &str, config_path: &Path) -> Result<bool> {
    if !config_path.is_file() {
        return Ok(false);
    }
    let mut config = BuilderConfig::load(config_path)?;
    let mut changed = false;
    if let Some(paths) = config.component_paths.as_mut() {
        if paths.remove(id).is_some() {
            changed = true;
            if paths.is_empty() {
                config.component_paths = None;
            }
        }
    }
    if id == "ffmpeg" {
        if config.ffmpeg_path.take().is_some() {
            changed = true;
        }
        if config.ffprobe_path.take().is_some() {
            changed = true;
        }
    }
    if changed {
        config.save(config_path)?;
    }
    Ok(changed)
}

/// Convenience helper combining [`media_options_from_config`] with optional
/// explicit overrides (for example CLI flags). Explicit values always win.
pub fn media_options_with_overrides(
    data_dir: &Path,
    config: &BuilderConfig,
    ffmpeg: Option<PathBuf>,
    ffprobe: Option<PathBuf>,
) -> Result<MediaOptions> {
    let mut options = media_options_from_config(data_dir, config)?;
    if ffmpeg.is_some() {
        options.ffmpeg = ffmpeg;
    }
    if ffprobe.is_some() {
        options.ffprobe = ffprobe;
    }
    Ok(options)
}

/// Return the resolved media tools for the ffmpeg component, if any.
pub fn resolve_ffmpeg_tools(
    data_dir: &Path,
    config: &BuilderConfig,
) -> Result<Option<MediaTools>> {
    Ok(resolve_component_tools("ffmpeg", data_dir, config)?.map(|tools| MediaTools {
        ffmpeg: tools.ffmpeg,
        ffprobe: tools.ffprobe,
    }))
}
