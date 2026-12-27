//! Stock extraction cache and verification report persistence.

use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::{Context, Result, anyhow, bail};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::stock::rpf;
use crate::stock::verify::{
    NativeStockReport, VerificationInputs, build_report_from_resolved, current_catalog_fingerprint,
    report_matches_inputs,
};

pub const EXTRACTION_FORMAT: &str = "extended-radios.stock-extraction/1";
pub const EXTRACTION_METADATA_NAME: &str = "extraction.json";
pub const VERIFICATION_NAME: &str = "verification.json";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StockSourceKind {
    DecodedDir,
    GameExtraction,
}

impl StockSourceKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            StockSourceKind::DecodedDir => "decoded_dir",
            StockSourceKind::GameExtraction => "game_extraction",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct FileFingerprint {
    pub path: String,
    pub size: u64,
    pub modified_ns: u64,
}

fn modified_ns(metadata: &fs::Metadata) -> u64 {
    metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|duration| duration.as_nanos() as u64)
        .unwrap_or(0)
}

fn resolved_path_string(path: &Path) -> String {
    fs::canonicalize(path)
        .unwrap_or_else(|_| path.to_path_buf())
        .to_string_lossy()
        .into_owned()
}

impl FileFingerprint {
    pub fn from_path(path: &Path) -> Result<Self> {
        let metadata = fs::metadata(path)
            .with_context(|| format!("cannot stat file {}", path.display()))?;
        if !metadata.is_file() {
            bail!("not a regular file: {}", path.display());
        }
        Ok(FileFingerprint {
            path: resolved_path_string(path),
            size: metadata.len(),
            modified_ns: modified_ns(&metadata),
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct StockFileInfo {
    pub path: String,
    pub size: u64,
    pub sha256: String,
    pub modified_ns: Option<u64>,
}

fn sha256_file(path: &Path) -> Result<String> {
    let bytes = fs::read(path)
        .with_context(|| format!("cannot read stock file {}", path.display()))?;
    let mut hasher = Sha256::new();
    hasher.update(&bytes);
    Ok(hex::encode(hasher.finalize()))
}

impl StockFileInfo {
    pub fn from_path(path: &Path) -> Result<Self> {
        let metadata = fs::metadata(path)
            .with_context(|| format!("cannot stat stock file {}", path.display()))?;
        if !metadata.is_file() {
            bail!("stock file is not a regular file: {}", path.display());
        }
        Ok(StockFileInfo {
            path: resolved_path_string(path),
            size: metadata.len(),
            sha256: sha256_file(path)?,
            modified_ns: Some(modified_ns(&metadata)),
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReportSource {
    pub source_kind: String,
    pub game_dir: Option<String>,
    pub stock_dir: Option<String>,
    pub cache_dir: String,
    pub audio_rpf: Option<FileFingerprint>,
    pub title_exe: Option<FileFingerprint>,
    pub nested_offset: Option<u64>,
    pub nested_size: Option<u64>,
    pub family86: StockFileInfo,
    pub family166: StockFileInfo,
}

#[derive(Debug, Clone)]
pub struct ResolvedStock {
    pub data_dir: PathBuf,
    pub cache_dir: PathBuf,
    pub source_kind: StockSourceKind,
    pub game_dir: Option<PathBuf>,
    pub stock_dir: Option<PathBuf>,
    pub audio_rpf: Option<FileFingerprint>,
    pub title_exe: Option<FileFingerprint>,
    pub nested_offset: Option<u64>,
    pub nested_size: Option<u64>,
    pub family86_path: PathBuf,
    pub family166_path: PathBuf,
    pub family86: StockFileInfo,
    pub family166: StockFileInfo,
    pub cache_hit: bool,
}

impl ResolvedStock {
    pub fn report_source(&self) -> ReportSource {
        ReportSource {
            source_kind: self.source_kind.as_str().to_string(),
            game_dir: self
                .game_dir
                .as_ref()
                .map(|path| resolved_path_string(path)),
            stock_dir: self
                .stock_dir
                .as_ref()
                .map(|path| resolved_path_string(path)),
            cache_dir: self.cache_dir.to_string_lossy().into_owned(),
            audio_rpf: self.audio_rpf.clone(),
            title_exe: self.title_exe.clone(),
            nested_offset: self.nested_offset,
            nested_size: self.nested_size,
            family86: self.family86.clone(),
            family166: self.family166.clone(),
        }
    }

    pub fn source_identity(&self) -> String {
        match self.source_kind {
            StockSourceKind::DecodedDir => format!(
                "decoded:{}",
                self.stock_dir
                    .as_ref()
                    .map(|path| resolved_path_string(path))
                    .unwrap_or_default()
            ),
            StockSourceKind::GameExtraction => format!(
                "game:{}|rpf:{}:{}:{}|exe:{}:{}:{}",
                self.game_dir
                    .as_ref()
                    .map(|path| resolved_path_string(path))
                    .unwrap_or_default(),
                self.audio_rpf
                    .as_ref()
                    .map(|fp| fp.path.as_str())
                    .unwrap_or(""),
                self.audio_rpf
                    .as_ref()
                    .map(|fp| fp.size)
                    .unwrap_or(0),
                self.audio_rpf
                    .as_ref()
                    .map(|fp| fp.modified_ns)
                    .unwrap_or(0),
                self.title_exe
                    .as_ref()
                    .map(|fp| fp.path.as_str())
                    .unwrap_or(""),
                self.title_exe
                    .as_ref()
                    .map(|fp| fp.size)
                    .unwrap_or(0),
                self.title_exe
                    .as_ref()
                    .map(|fp| fp.modified_ns)
                    .unwrap_or(0),
            ),
        }
    }

    pub fn verification_inputs(&self, catalog_fingerprint: &str) -> VerificationInputs {
        VerificationInputs {
            family86_sha256: self.family86.sha256.clone(),
            family86_size: self.family86.size,
            family166_sha256: self.family166.sha256.clone(),
            family166_size: self.family166.size,
            catalog_fingerprint: catalog_fingerprint.to_string(),
            source_identity: self.source_identity(),
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct EnsureStockOptions {
    pub game_dir: Option<PathBuf>,
    pub stock_dir: Option<PathBuf>,
    pub data_dir: Option<PathBuf>,
    pub audio_rpf: Option<PathBuf>,
    pub title_exe: Option<PathBuf>,
    pub refresh: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExtractionMetadata {
    pub format: String,
    pub extracted_at: String,
    pub game_dir: Option<String>,
    pub audio_rpf: FileFingerprint,
    pub title_exe: FileFingerprint,
    pub nested_offset: u64,
    pub nested_size: u64,
    pub family86: StockFileInfo,
    pub family166: StockFileInfo,
}

pub fn stock_cache_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("cache").join("stock")
}

pub fn verification_cache_path(data_dir: &Path) -> PathBuf {
    stock_cache_dir(data_dir).join(VERIFICATION_NAME)
}

fn resolve_data_dir(options: &EnsureStockOptions) -> Result<PathBuf> {
    if let Some(data_dir) = &options.data_dir {
        return Ok(data_dir.clone());
    }
    Ok(crate::config::DataPaths::resolve()?.root)
}

fn atomic_write(path: &Path, data: &[u8]) -> Result<()> {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let Some(name) = path.file_name() else {
        bail!("output path must name a file: {}", path.display());
    };
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)
        .with_context(|| format!("cannot create directory {}", parent.display()))?;
    let serial = COUNTER.fetch_add(1, Ordering::Relaxed);
    let temp = parent.join(format!(
        ".{}.{}.{}.tmp",
        name.to_string_lossy(),
        std::process::id(),
        serial
    ));
    {
        let mut file = File::create(&temp)
            .with_context(|| format!("cannot create temporary file {}", temp.display()))?;
        file.write_all(data)
            .with_context(|| format!("cannot write temporary file {}", temp.display()))?;
        file.sync_all().ok();
    }
    if let Err(error) = fs::rename(&temp, path) {
        if path.exists() {
            let _ = fs::remove_file(path);
            if let Err(second) = fs::rename(&temp, path) {
                let _ = fs::remove_file(&temp);
                return Err(second)
                    .with_context(|| format!("cannot replace {}", path.display()));
            }
        } else {
            let _ = fs::remove_file(&temp);
            return Err(error).with_context(|| format!("cannot write {}", path.display()));
        }
    }
    Ok(())
}

fn atomic_write_json<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    let text = serde_json::to_string_pretty(value)? + "\n";
    atomic_write(path, text.as_bytes())
}

fn validate_family_file(path: &Path, expected_family: u32) -> Result<()> {
    let metadata = fs::metadata(path)
        .with_context(|| format!("missing decoded stock resource: {}", path.display()))?;
    if !metadata.is_file() || metadata.len() < 8 {
        bail!(
            "missing decoded stock resource: {} (expected at least 8 bytes)",
            path.display()
        );
    }
    let mut file = File::open(path)
        .with_context(|| format!("cannot read stock resource {}", path.display()))?;
    let mut raw = [0u8; 4];
    file.read_exact(&mut raw)
        .with_context(|| format!("cannot read stock resource {}", path.display()))?;
    let got = u32::from_le_bytes(raw);
    if got != expected_family {
        bail!(
            "{} starts with family {got}, expected {expected_family}",
            path.display()
        );
    }
    Ok(())
}

pub fn ensure_stock_config(options: &EnsureStockOptions) -> Result<ResolvedStock> {
    let data_dir = resolve_data_dir(options)?;
    let cache_dir = stock_cache_dir(&data_dir);

    if let Some(stock_dir) = &options.stock_dir {
        let family86_path = stock_dir.join("family86.bin");
        let family166_path = stock_dir.join("family166.bin");
        validate_family_file(&family86_path, 86)?;
        validate_family_file(&family166_path, 166)?;
        let family86 = StockFileInfo::from_path(&family86_path)?;
        let family166 = StockFileInfo::from_path(&family166_path)?;
        return Ok(ResolvedStock {
            data_dir,
            cache_dir,
            source_kind: StockSourceKind::DecodedDir,
            game_dir: None,
            stock_dir: Some(stock_dir.clone()),
            audio_rpf: None,
            title_exe: None,
            nested_offset: None,
            nested_size: None,
            family86_path,
            family166_path,
            family86,
            family166,
            cache_hit: false,
        });
    }

    let game_dir = options.game_dir.clone();
    let audio_rpf_path = if let Some(path) = &options.audio_rpf {
        path.clone()
    } else if let Some(game_dir) = &game_dir {
        rpf::resolve_audio_rpf(game_dir)?
    } else {
        bail!(
            "stock resources are not decoded. Pass --game-dir DIR (containing audio.rpf and the title executable) or --stock-dir DIR"
        );
    };
    if !audio_rpf_path.is_file() {
        bail!("audio.rpf not found: {}", audio_rpf_path.display());
    }
    let title_exe_path = if let Some(path) = &options.title_exe {
        path.clone()
    } else {
        let parent = audio_rpf_path.parent().unwrap_or_else(|| Path::new("."));
        rpf::find_title_executable_in(parent)
            .or_else(|| game_dir.as_deref().and_then(rpf::find_title_executable_in))
            .ok_or_else(|| {
                anyhow!(
                    "title executable needed to decrypt the archive directory; pass --exe PATH"
                )
            })?
    };
    if !title_exe_path.is_file() {
        bail!(
            "title executable needed to decrypt the archive directory; pass --exe PATH (not found: {})",
            title_exe_path.display()
        );
    }
    let audio_fp = FileFingerprint::from_path(&audio_rpf_path)?;
    let exe_fp = FileFingerprint::from_path(&title_exe_path)?;

    let family86_path = cache_dir.join("family86.bin");
    let family166_path = cache_dir.join("family166.bin");
    let metadata_path = cache_dir.join(EXTRACTION_METADATA_NAME);

    let mut cached_info: Option<(FileFingerprint, FileFingerprint, u64, u64)> = None;
    if !options.refresh && metadata_path.is_file() {
        if let Ok(raw) = fs::read_to_string(&metadata_path) {
            if let Ok(metadata) = serde_json::from_str::<ExtractionMetadata>(&raw) {
                if metadata.format == EXTRACTION_FORMAT
                    && metadata.audio_rpf == audio_fp
                    && metadata.title_exe == exe_fp
                    && family86_path.is_file()
                    && family166_path.is_file()
                    && validate_family_file(&family86_path, 86).is_ok()
                    && validate_family_file(&family166_path, 166).is_ok()
                {
                    if let (Ok(info86), Ok(info166)) = (
                        StockFileInfo::from_path(&family86_path),
                        StockFileInfo::from_path(&family166_path),
                    ) {
                        if info86.size == metadata.family86.size
                            && info86.sha256 == metadata.family86.sha256
                            && info166.size == metadata.family166.size
                            && info166.sha256 == metadata.family166.sha256
                        {
                            cached_info = Some((
                                metadata.audio_rpf.clone(),
                                metadata.title_exe.clone(),
                                metadata.nested_offset,
                                metadata.nested_size,
                            ));
                            // Keep the freshly computed info/path values.
                            let _ = (info86, info166);
                        }
                    }
                }
            }
        }
    }
    if cached_info.is_some() {
        let family86 = StockFileInfo::from_path(&family86_path)?;
        let family166 = StockFileInfo::from_path(&family166_path)?;
        let (audio_rpf, title_exe, nested_offset, nested_size) = cached_info.unwrap();
        return Ok(ResolvedStock {
            data_dir,
            cache_dir,
            source_kind: StockSourceKind::GameExtraction,
            game_dir,
            stock_dir: None,
            audio_rpf: Some(audio_rpf),
            title_exe: Some(title_exe),
            nested_offset: Some(nested_offset),
            nested_size: Some(nested_size),
            family86_path,
            family166_path,
            family86,
            family166,
            cache_hit: true,
        });
    }

    fs::create_dir_all(&cache_dir)
        .with_context(|| format!("cannot create stock cache directory {}", cache_dir.display()))?;
    let extracted = rpf::extract_stock_config(&audio_rpf_path, &title_exe_path, &cache_dir)?;
    let family86 = StockFileInfo::from_path(&extracted.family86_path)?;
    let family166 = StockFileInfo::from_path(&extracted.family166_path)?;
    let metadata = ExtractionMetadata {
        format: EXTRACTION_FORMAT.to_string(),
        extracted_at: Utc::now().to_rfc3339(),
        game_dir: game_dir.as_ref().map(|path| resolved_path_string(path)),
        audio_rpf: audio_fp.clone(),
        title_exe: exe_fp.clone(),
        nested_offset: extracted.nested_offset,
        nested_size: extracted.nested_size,
        family86: family86.clone(),
        family166: family166.clone(),
    };
    atomic_write_json(&metadata_path, &metadata)?;
    Ok(ResolvedStock {
        data_dir,
        cache_dir,
        source_kind: StockSourceKind::GameExtraction,
        game_dir,
        stock_dir: None,
        audio_rpf: Some(audio_fp),
        title_exe: Some(exe_fp),
        nested_offset: Some(extracted.nested_offset),
        nested_size: Some(extracted.nested_size),
        family86_path: extracted.family86_path,
        family166_path: extracted.family166_path,
        family86,
        family166,
        cache_hit: false,
    })
}

pub fn load_cached_report(
    data_dir: &Path,
    inputs: &VerificationInputs,
) -> Result<Option<NativeStockReport>> {
    let path = verification_cache_path(data_dir);
    if !path.is_file() {
        return Ok(None);
    }
    let raw = match fs::read_to_string(&path) {
        Ok(raw) => raw,
        Err(_) => return Ok(None),
    };
    let report: NativeStockReport = match serde_json::from_str(&raw) {
        Ok(report) => report,
        Err(_) => return Ok(None),
    };
    if report_matches_inputs(&report, inputs) {
        Ok(Some(report))
    } else {
        Ok(None)
    }
}

pub fn save_cached_report(data_dir: &Path, report: &NativeStockReport) -> Result<PathBuf> {
    let path = verification_cache_path(data_dir);
    atomic_write_json(&path, report)?;
    Ok(path)
}

pub fn cached_verification_exists(data_dir: &Path) -> bool {
    verification_cache_path(data_dir).is_file()
}

pub fn verify_stock(
    options: &EnsureStockOptions,
    refresh: bool,
) -> Result<NativeStockReport> {
    let mut options = options.clone();
    if refresh {
        options.refresh = true;
    }
    let resolved = ensure_stock_config(&options)?;
    let catalog_fingerprint = current_catalog_fingerprint();
    let inputs = resolved.verification_inputs(&catalog_fingerprint);
    if !refresh {
        if let Some(report) = load_cached_report(&resolved.data_dir, &inputs)? {
            return Ok(report);
        }
    }
    let catalog = crate::catalog::embedded();
    let report = build_report_from_resolved(&resolved, catalog)?;
    save_cached_report(&resolved.data_dir, &report)?;
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stock_cache_dir_is_under_data_dir() {
        let root = Path::new("data-root");
        assert_eq!(stock_cache_dir(root), root.join("cache").join("stock"));
        assert_eq!(
            verification_cache_path(root),
            root.join("cache").join("stock").join("verification.json")
        );
    }
}
