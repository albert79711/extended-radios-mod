use std::fs;
use std::path::{Path, PathBuf};

use radios_core::components::{
    ArchiveKind, ComponentArtifact, ComponentStatus, ComponentToolSource, ExtractLimits,
    ExtractSpec, InstalledState, INSTALLED_STATE_FORMAT, clear_component_location,
    embedded_manifest, extract_archive_safe, installed_state_path, list_components,
    locate_existing, managed_version_dir, media_options_from_config, remove_component,
    resolve_component_tools, store_located_component, verify_downloaded_artifact,
};
use radios_core::config::BuilderConfig;
use sha2::{Digest, Sha256};

fn assets_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("assets")
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex::encode(hasher.finalize())
}

fn tool_names() -> (&'static str, &'static str) {
    if cfg!(windows) {
        ("ffmpeg.exe", "ffprobe.exe")
    } else {
        ("ffmpeg", "ffprobe")
    }
}

#[test]
fn embedded_manifest_pins_ffmpeg_artifacts() {
    let manifest = embedded_manifest().unwrap();
    assert_eq!(manifest.format, "extended-radios.components/1");
    let ffmpeg = manifest
        .components
        .iter()
        .find(|component| component.id == "ffmpeg")
        .expect("ffmpeg component");
    assert!(!ffmpeg.version.is_empty());
    assert!(ffmpeg.license.name.to_ascii_lowercase().contains("lgpl"));
    assert!(ffmpeg.license.source_url.starts_with("https://"));
    assert!(ffmpeg.source.starts_with("https://"));
    for platform in ["windows-x64", "linux-x64"] {
        let artifact = ffmpeg
            .artifacts
            .iter()
            .find(|artifact| artifact.platform == platform)
            .unwrap_or_else(|| panic!("missing artifact for {platform}"));
        assert!(artifact.url.starts_with("https://"));
        assert!(!artifact.url.contains("/latest/"));
        assert_eq!(artifact.sha256.len(), 64);
        assert!(artifact.size > 10_000_000);
        assert!(artifact.ffmpeg_entry.contains("ffmpeg"));
        assert!(artifact.ffprobe_entry.contains("ffprobe"));
        assert!(artifact.license_entry.as_deref().unwrap_or("").ends_with("LICENSE.txt"));
    }
    let windows = ffmpeg
        .artifacts
        .iter()
        .find(|a| a.platform == "windows-x64")
        .unwrap();
    let linux = ffmpeg
        .artifacts
        .iter()
        .find(|a| a.platform == "linux-x64")
        .unwrap();
    assert_eq!(windows.archive, ArchiveKind::Zip);
    assert_eq!(linux.archive, ArchiveKind::TarXz);
    let manifest_text = radios_core::components::MANIFEST_JSON;
    assert!(manifest_text.contains("8.1.4-49-gaa9f7a5289"));
}

#[test]
fn checksum_and_size_verification_rejects_tampering() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("artifact.bin");
    let bytes = b"good-artifact-bytes";
    fs::write(&path, bytes).unwrap();
    let artifact = ComponentArtifact {
        platform: "linux-x64".to_string(),
        url: "https://example.invalid/artifact.zip".to_string(),
        sha256: sha256_hex(bytes),
        size: bytes.len() as u64,
        archive: ArchiveKind::Zip,
        ffmpeg_entry: "bin/ffmpeg".to_string(),
        ffprobe_entry: "bin/ffprobe".to_string(),
        license_entry: None,
    };
    verify_downloaded_artifact(&path, &artifact).unwrap();

    let mut tampered = bytes.to_vec();
    tampered[0] = b'X';
    fs::write(&path, &tampered).unwrap();
    let err = verify_downloaded_artifact(&path, &artifact).unwrap_err();
    assert!(err.to_string().contains("SHA-256 mismatch"), "{err}");

    fs::write(&path, b"short").unwrap();
    let err = verify_downloaded_artifact(&path, &artifact).unwrap_err();
    assert!(err.to_string().contains("size"), "{err}");
}

fn assert_safe_extract(kind: ArchiveKind, archive: &Path, expected: &[u8]) {
    let dir = tempfile::tempdir().unwrap();
    let dest = dir.path().join("out");
    let specs = vec![ExtractSpec {
        entry: "prefix/bin/tool".to_string(),
        dest: "bin/tool".to_string(),
    }];
    let summary = extract_archive_safe(
        archive,
        kind,
        &specs,
        &dest,
        &ExtractLimits {
            max_files: 4,
            max_total_bytes: 1024 * 1024,
        },
    )
    .unwrap();
    assert_eq!(summary.files.len(), 1);
    assert_eq!(summary.files[0].entry, "prefix/bin/tool");
    assert_eq!(summary.files[0].dest, "bin/tool");
    assert_eq!(fs::read(dest.join("bin/tool")).unwrap(), expected);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(dest.join("bin/tool"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o111, 0o111, "exec bits must be preserved");
    }
}

#[test]
fn safe_extraction_handles_zip_and_tar_xz_and_rejects_traversal() {
    let assets = assets_dir();
    assert_safe_extract(
        ArchiveKind::Zip,
        &assets.join("safe.zip"),
        b"tool-data",
    );
    assert_safe_extract(
        ArchiveKind::TarXz,
        &assets.join("safe.tar.xz"),
        b"tool-data",
    );

    let specs = vec![ExtractSpec {
        entry: "prefix/bin/tool".to_string(),
        dest: "bin/tool".to_string(),
    }];
    let limits = ExtractLimits::default();
    for (kind, name) in [
        (ArchiveKind::Zip, "traversal.zip"),
        (ArchiveKind::Zip, "absolute.zip"),
        (ArchiveKind::TarXz, "traversal.tar.xz"),
        (ArchiveKind::TarXz, "absolute.tar.xz"),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let err = extract_archive_safe(
            &assets.join(name),
            kind,
            &specs,
            &dir.path().join("out"),
            &limits,
        )
        .unwrap_err();
        let message = format!("{err:#}");
        assert!(
            message.contains("escapes") || message.contains("absolute"),
            "{name}: {message}"
        );
    }

    // Limits cap extraction even for an otherwise safe archive.
    let dir = tempfile::tempdir().unwrap();
    let err = extract_archive_safe(
        &assets.join("safe.zip"),
        ArchiveKind::Zip,
        &specs,
        &dir.path().join("out"),
        &ExtractLimits {
            max_files: 1,
            max_total_bytes: 2,
        },
    )
    .unwrap_err();
    assert!(format!("{err:#}").contains("limit"), "{err:#}");
}

#[test]
fn locate_store_clear_and_managed_resolution() {
    let dir = tempfile::tempdir().unwrap();
    let data_dir = dir.path().join("data");
    let config_path = data_dir.join("config.json");
    let (ffmpeg_name, ffprobe_name) = tool_names();

    // A located external folder can be stored in config offline.
    let external = dir.path().join("existing-ffmpeg");
    fs::create_dir_all(external.join("bin")).unwrap();
    fs::write(external.join("bin").join(ffmpeg_name), b"ffmpeg-external").unwrap();
    fs::write(external.join("bin").join(ffprobe_name), b"ffprobe-external").unwrap();
    let located = locate_existing("ffmpeg", &external).unwrap();
    assert!(located.ffmpeg.ends_with(ffmpeg_name));
    assert!(located.ffprobe.ends_with(ffprobe_name));
    assert_eq!(located.source, ComponentToolSource::Configured);

    let stored = store_located_component("ffmpeg", &external, &config_path).unwrap();
    let config = BuilderConfig::load_resolved(&config_path).unwrap();
    assert!(config.ffmpeg_path.is_some());
    assert!(config.component_paths.as_ref().unwrap().contains_key("ffmpeg"));
    let resolved = resolve_component_tools("ffmpeg", &data_dir, &config)
        .unwrap()
        .unwrap();
    assert_eq!(resolved.source, ComponentToolSource::Configured);
    assert_eq!(resolved.ffmpeg, stored.ffmpeg);

    let media = media_options_from_config(&data_dir, &config).unwrap();
    assert_eq!(media.ffmpeg.as_deref(), Some(stored.ffmpeg.as_path()));
    assert_eq!(media.ffprobe.as_deref(), Some(stored.ffprobe.as_path()));

    let listed = list_components(&data_dir, &config).unwrap();
    let ffmpeg_info = listed.iter().find(|item| item.id == "ffmpeg").unwrap();
    assert_eq!(ffmpeg_info.status, ComponentStatus::Ready);
    assert!(!ffmpeg_info.installed);
    assert_eq!(
        ffmpeg_info.resolved_path.as_deref(),
        Some(stored.ffmpeg.to_string_lossy().as_ref())
    );

    // A managed installation layout matches find_managed_tool and wins once
    // the located override is cleared.
    let manifest = embedded_manifest().unwrap();
    let def = manifest.components.iter().find(|c| c.id == "ffmpeg").unwrap();
    let version_dir = managed_version_dir(&data_dir, "ffmpeg", &def.version);
    fs::create_dir_all(version_dir.join("bin")).unwrap();
    fs::write(version_dir.join("bin").join(ffmpeg_name), b"ffmpeg-managed").unwrap();
    fs::write(version_dir.join("bin").join(ffprobe_name), b"ffprobe-managed").unwrap();
    fs::write(version_dir.join("LICENSE.txt"), b"LGPL").unwrap();
    let state = InstalledState {
        format: INSTALLED_STATE_FORMAT.to_string(),
        id: "ffmpeg".to_string(),
        version: def.version.clone(),
        platform: radios_core::components::platform_key().unwrap().to_string(),
        installed_at: "2026-01-01T00:00:00Z".to_string(),
        archive_url: "https://example.invalid/archive".to_string(),
        archive_sha256: "0".repeat(64),
        archive_size: 1,
        ffmpeg_rel: format!("bin/{ffmpeg_name}"),
        ffprobe_rel: format!("bin/{ffprobe_name}"),
        license_rel: Some("LICENSE.txt".to_string()),
        ffmpeg_version: "ffmpeg version test".to_string(),
        ffprobe_version: "ffprobe version test".to_string(),
    };
    fs::create_dir_all(
        installed_state_path(&data_dir, "ffmpeg")
            .parent()
            .unwrap(),
    )
    .unwrap();
    fs::write(
        installed_state_path(&data_dir, "ffmpeg"),
        serde_json::to_string_pretty(&state).unwrap(),
    )
    .unwrap();

    assert!(clear_component_location("ffmpeg", &config_path).unwrap());
    let config = BuilderConfig::load_resolved(&config_path).unwrap();
    let resolved = resolve_component_tools("ffmpeg", &data_dir, &config)
        .unwrap()
        .unwrap();
    assert_eq!(resolved.source, ComponentToolSource::Installed);
    assert!(resolved.ffmpeg.starts_with(&version_dir));
    let listed = list_components(&data_dir, &config).unwrap();
    let ffmpeg_info = listed.iter().find(|item| item.id == "ffmpeg").unwrap();
    assert_eq!(ffmpeg_info.status, ComponentStatus::Installed);
    assert!(ffmpeg_info.installed);
    assert_eq!(ffmpeg_info.installed_version.as_deref(), Some(def.version.as_str()));
    assert_eq!(
        ffmpeg_info.license_path.as_deref(),
        Some(version_dir.join("LICENSE.txt").to_string_lossy().as_ref())
    );

    let removed = remove_component("ffmpeg", &data_dir).unwrap();
    assert!(removed.removed_dir.is_some());
    assert!(!version_dir.exists());
    assert!(!installed_state_path(&data_dir, "ffmpeg").exists());

    // Invalid explicit configured paths are strict errors, not silent fallbacks.
    let mut broken = BuilderConfig::default();
    broken.ffmpeg_path = Some(dir.path().join("missing-ffmpeg").to_string_lossy().into_owned());
    let err = resolve_component_tools("ffmpeg", &data_dir, &broken).unwrap_err();
    assert!(err.to_string().contains("ffmpeg"), "{err}");
    let listed = list_components(&data_dir, &broken).unwrap();
    let info = listed.iter().find(|item| item.id == "ffmpeg").unwrap();
    assert_eq!(info.status, ComponentStatus::Missing);
}
